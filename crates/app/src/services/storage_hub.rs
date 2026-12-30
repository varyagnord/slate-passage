//! Multi-S3 & Local Storage Routing, Active Replication, Presigned/Proxy Serving, and Backup Engine.

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use tokio::sync::{Notify, RwLock};
use url::Url;
use uuid::Uuid;

use crate::{error::AppError, services::oauth_secret, state::AppState};

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const CACHE_TTL: Duration = Duration::from_secs(3);
const MAX_READ_BYTES: usize = 512 * 1024 * 1024;
const WORKER_BATCH: i64 = 24;
const RETRY_DELAYS_SECS: [i64; 6] = [15, 60, 300, 900, 3600, 14400];

static SNAPSHOT_CACHE: OnceLock<RwLock<Option<(Instant, Arc<StorageSnapshot>)>>> = OnceLock::new();
static CLIENT_POOL: OnceLock<RwLock<std::collections::HashMap<(String, u16, u64), (Instant, reqwest::Client)>>> = OnceLock::new();
static WORKER_WAKE: OnceLock<Arc<Notify>> = OnceLock::new();

const CLIENT_POOL_TTL: Duration = Duration::from_secs(60);

fn cache_lock() -> &'static RwLock<Option<(Instant, Arc<StorageSnapshot>)>> {
    SNAPSHOT_CACHE.get_or_init(|| RwLock::new(None))
}

fn client_pool_lock() -> &'static RwLock<std::collections::HashMap<(String, u16, u64), (Instant, reqwest::Client)>> {
    CLIENT_POOL.get_or_init(|| RwLock::new(std::collections::HashMap::new()))
}

fn wake_handle() -> &'static Arc<Notify> {
    WORKER_WAKE.get_or_init(|| Arc::new(Notify::new()))
}

pub fn wake_worker() {
    wake_handle().notify_one();
}

pub async fn invalidate_cache() {
    let mut guard = cache_lock().write().await;
    *guard = None;
}

pub fn secret_aad(target_id: Uuid) -> String {
    format!("miropencart/s3-target/v1:{target_id}")
}

pub fn allow_private_endpoints() -> bool {
    std::env::var("S3_ALLOW_PRIVATE_ENDPOINTS")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

#[derive(Clone, Debug)]
pub struct StorageTarget {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub provider: String,
    pub endpoint_url: String,
    pub region: String,
    pub bucket: String,
    pub key_prefix: String,
    pub path_style: bool,
    pub access_key_id: String,
    pub secret_key_cipher: Vec<u8>,
    pub public_base_url: String,
    pub enabled: bool,
    pub role_write: bool,
    pub role_backup: bool,
    pub use_for_releases: bool,
    pub use_for_media: bool,
    pub priority: i32,
}

#[derive(Clone, Debug)]
pub struct StoragePolicy {
    pub revision: i64,
    pub enabled: bool,
    pub write_mode: String,
    pub serve_mode: String,
    pub primary_target_id: Option<Uuid>,
    pub backup_mode: String,
    pub backup_releases: bool,
    pub backup_media: bool,
    pub backup_db_manifest: bool,
    pub backup_retention_days: i32,
    pub backup_interval_hours: i32,
    pub local_cache_evict_after_sync: bool,
}

impl Default for StoragePolicy {
    fn default() -> Self {
        Self {
            revision: 1,
            enabled: false,
            write_mode: "local_only".to_owned(),
            serve_mode: "local_only".to_owned(),
            primary_target_id: None,
            backup_mode: "off".to_owned(),
            backup_releases: true,
            backup_media: true,
            backup_db_manifest: true,
            backup_retention_days: 30,
            backup_interval_hours: 24,
            local_cache_evict_after_sync: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StorageSnapshot {
    pub policy: StoragePolicy,
    pub targets: Vec<StorageTarget>,
}

impl StorageSnapshot {
    pub fn target(&self, id: Uuid) -> Option<&StorageTarget> {
        self.targets.iter().find(|t| t.id == id)
    }

    pub fn primary_target(&self, kind: &str) -> Option<&StorageTarget> {
        if !self.policy.enabled {
            return None;
        }
        let fits_kind = |t: &StorageTarget| {
            t.enabled
                && match kind {
                    "release" => t.use_for_releases,
                    "media" => t.use_for_media,
                    _ => true,
                }
        };
        if let Some(pid) = self.policy.primary_target_id
            && let Some(found) = self.targets.iter().find(|t| t.id == pid && fits_kind(t))
        {
            return Some(found);
        }
        self.targets
            .iter()
            .find(|t| t.role_write && fits_kind(t))
            .or_else(|| self.targets.iter().find(|t| fits_kind(t)))
    }

    pub fn write_targets_for(&self, kind: &str) -> Vec<(&StorageTarget, &'static str)> {
        if !self.policy.enabled || self.policy.write_mode == "local_only" {
            return Vec::new();
        }
        let fits_kind = |t: &StorageTarget| {
            t.enabled
                && match kind {
                    "release" => t.use_for_releases,
                    "media" => t.use_for_media,
                    _ => true,
                }
        };
        let primary_id = self
            .policy
            .primary_target_id
            .filter(|pid| self.targets.iter().any(|t| t.id == *pid && fits_kind(t)))
            .or_else(|| {
                self.targets
                    .iter()
                    .find(|t| t.role_write && fits_kind(t))
                    .map(|t| t.id)
            });

        let mut out = Vec::new();
        match self.policy.write_mode.as_str() {
            "local_plus_primary_s3" | "primary_s3_only" => {
                if let Some(pid) = primary_id
                    && let Some(t) = self.targets.iter().find(|t| t.id == pid && fits_kind(t))
                {
                    out.push((t, "primary"));
                }
            }
            "local_plus_all_write_s3" => {
                for t in &self.targets {
                    if t.role_write && fits_kind(t) {
                        let role = if Some(t.id) == primary_id {
                            "primary"
                        } else {
                            "mirror"
                        };
                        out.push((t, role));
                    }
                }
                if let Some(pid) = primary_id
                    && !out.iter().any(|(t, _)| t.id == pid)
                    && let Some(t) = self.targets.iter().find(|t| t.id == pid && fits_kind(t))
                {
                    out.push((t, "primary"));
                }
            }
            _ => {}
        }
        out
    }

    pub fn backup_targets_for(&self, kind: &str) -> Vec<&StorageTarget> {
        if !self.policy.enabled || self.policy.backup_mode == "off" {
            return Vec::new();
        }
        let kind_enabled = match kind {
            "release" => self.policy.backup_releases,
            "media" => self.policy.backup_media,
            "manifest" => self.policy.backup_db_manifest,
            _ => false,
        };
        if !kind_enabled {
            return Vec::new();
        }
        self.targets
            .iter()
            .filter(|t| {
                t.enabled
                    && t.role_backup
                    && match kind {
                        "release" => t.use_for_releases,
                        "media" => t.use_for_media,
                        _ => true,
                    }
            })
            .collect()
    }

    pub fn read_candidates_for(&self, kind: &str) -> Vec<&StorageTarget> {
        if !self.policy.enabled || self.policy.serve_mode == "local_only" {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(primary) = self.primary_target(kind) {
            out.push(primary);
        }
        for t in &self.targets {
            let fits = t.enabled
                && match kind {
                    "release" => t.use_for_releases,
                    "media" => t.use_for_media,
                    _ => true,
                };
            if fits && !out.iter().any(|x| x.id == t.id) {
                out.push(t);
            }
        }
        out
    }
}

pub fn provider_label_ru(provider: &str) -> &'static str {
    match provider {
        "yandex" => "Yandex Object Storage",
        "selectel" => "Selectel S3",
        "vk_cloud" => "VK Cloud S3",
        "cloud_ru" => "Cloud.ru S3",
        "timeweb" => "Timeweb Cloud S3",
        "beget" => "Beget S3",
        "firstvds" => "FirstVDS S3",
        "aws" => "Amazon S3",
        "cloudflare_r2" => "Cloudflare R2",
        "minio" => "MinIO (Self-hosted)",
        _ => "Другое S3",
    }
}

pub fn write_mode_label_ru(mode: &str) -> &'static str {
    match mode {
        "local_only" => "Только локальный диск",
        "local_plus_primary_s3" => "Локальный диск + Основное S3",
        "local_plus_all_write_s3" => "Локальный диск + Все активные S3-хранилища",
        "primary_s3_only" => "Основное S3 (с буферной загрузкой через сервер)",
        _ => "Только локальный диск",
    }
}

pub fn serve_mode_label_ru(mode: &str) -> &'static str {
    match mode {
        "local_only" => "Только локальный диск",
        "local_first_then_s3" => "Локальный диск → фоллбэк на S3",
        "s3_proxy" => "Прокси через сервер из S3 (+ локальный фоллбэк)",
        "s3_redirect" => "Прямой редирект 307 в S3 / CDN",
        _ => "Только локальный диск",
    }
}

pub fn backup_mode_label_ru(mode: &str) -> &'static str {
    match mode {
        "off" => "Выключено",
        "all_backup_targets" => "Во все активные S3 для резервных копий",
        _ => "Выключено",
    }
}

pub async fn load_snapshot(db: &sqlx::PgPool) -> Arc<StorageSnapshot> {
    if let Some((at, snap)) = cache_lock().read().await.as_ref()
        && at.elapsed() < CACHE_TTL
    {
        return Arc::clone(snap);
    }
    let fresh = Arc::new(fetch_snapshot_uncached(db).await);
    let mut guard = cache_lock().write().await;
    *guard = Some((Instant::now(), Arc::clone(&fresh)));
    fresh
}

pub async fn fetch_snapshot_uncached(db: &sqlx::PgPool) -> StorageSnapshot {
    let policy_row = sqlx::query_as::<
        _,
        (
            i64,
            bool,
            String,
            String,
            Option<Uuid>,
            String,
            bool,
            bool,
            bool,
            i32,
            i32,
            bool,
        ),
    >(
        "SELECT revision, enabled, write_mode, serve_mode, primary_target_id,
                backup_mode, backup_releases, backup_media, backup_db_manifest,
                backup_retention_days, backup_interval_hours, local_cache_evict_after_sync
         FROM storage_policy WHERE id = 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    let policy = match policy_row {
        Some((
            revision,
            enabled,
            write_mode,
            serve_mode,
            primary_target_id,
            backup_mode,
            backup_releases,
            backup_media,
            backup_db_manifest,
            backup_retention_days,
            backup_interval_hours,
            local_cache_evict_after_sync,
        )) => StoragePolicy {
            revision,
            enabled,
            write_mode,
            serve_mode,
            primary_target_id,
            backup_mode,
            backup_releases,
            backup_media,
            backup_db_manifest,
            backup_retention_days,
            backup_interval_hours,
            local_cache_evict_after_sync,
        },
        None => StoragePolicy::default(),
    };

    let target_rows = sqlx::query(
        "SELECT id, slug, title, provider, endpoint_url, region, bucket, key_prefix,
                path_style, access_key_id, secret_key_cipher, public_base_url,
                enabled, role_write, role_backup, use_for_releases, use_for_media, priority
         FROM storage_targets
         ORDER BY priority ASC, created_at ASC",
    ).try_map(|row: sqlx::postgres::PgRow| { use sqlx::Row; Ok((row.try_get::<Uuid,_>(0)?,row.try_get::<String,_>(1)?,row.try_get::<String,_>(2)?,row.try_get::<String,_>(3)?,row.try_get::<String,_>(4)?,row.try_get::<String,_>(5)?,row.try_get::<String,_>(6)?,row.try_get::<String,_>(7)?,row.try_get::<bool,_>(8)?,row.try_get::<String,_>(9)?,row.try_get::<Vec<u8>,_>(10)?,row.try_get::<String,_>(11)?,row.try_get::<bool,_>(12)?,row.try_get::<bool,_>(13)?,row.try_get::<bool,_>(14)?,row.try_get::<bool,_>(15)?,row.try_get::<bool,_>(16)?,row.try_get::<i32,_>(17)?)) })
    .fetch_all(db)
    .await
    .unwrap_or_default();

    let targets = target_rows
        .into_iter()
        .map(
            |(
                id,
                slug,
                title,
                provider,
                endpoint_url,
                region,
                bucket,
                key_prefix,
                path_style,
                access_key_id,
                secret_key_cipher,
                public_base_url,
                enabled,
                role_write,
                role_backup,
                use_for_releases,
                use_for_media,
                priority,
            )| StorageTarget {
                id,
                slug,
                title,
                provider,
                endpoint_url,
                region,
                bucket,
                key_prefix,
                path_style,
                access_key_id,
                secret_key_cipher,
                public_base_url,
                enabled,
                role_write,
                role_backup,
                use_for_releases,
                use_for_media,
                priority,
            },
        )
        .collect();

    StorageSnapshot { policy, targets }
}

pub fn normalize_endpoint_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = Url::parse(trimmed).map_err(|_| {
        AppError::BadRequest("Некорректный Endpoint URL S3 (ожидается https://...)".into())
    })?;
    let allow_priv = allow_private_endpoints();
    if trimmed.len() > 256
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(AppError::BadRequest(
            "Endpoint URL не должен содержать логин, параметры или фрагмент".into(),
        ));
    }
    if url.scheme() != "https" && !(allow_priv && url.scheme() == "http") {
        return Err(AppError::BadRequest(
            "Для подключения S3 требуется протокол https://".into(),
        ));
    }
    match url.host() {
        Some(url::Host::Domain(host)) => {
            if host.is_empty()
                || (!allow_priv && (!host.contains('.') || host.ends_with('.')))
            {
                return Err(AppError::BadRequest("Укажите корректный домен S3".into()));
            }
        }
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) if allow_priv => {}
        _ => {
            return Err(AppError::BadRequest(
                "Укажите доменное имя публичного S3-эндпоинта".into(),
            ));
        }
    }
    Ok(trimmed.to_owned())
}

pub fn normalize_public_base_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let url = Url::parse(trimmed).map_err(|_| {
        AppError::BadRequest("Некорректный публичный URL / CDN бакета".into())
    })?;
    if trimmed.len() > 256
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || !matches!(url.host(), Some(url::Host::Domain(h)) if h.contains('.') && !h.ends_with('.'))
    {
        return Err(AppError::BadRequest(
            "Публичный CDN URL должен начинаться с https:// и указывать на домен".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn normalize_prefix(raw: &str) -> Result<String, AppError> {
    let cleaned = raw.trim().trim_matches('/');
    if cleaned.len() > 120 {
        return Err(AppError::BadRequest("Префикс пути не должен превышать 120 символов".into()));
    }
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    if cleaned.contains('\\')
        || cleaned.contains("..")
        || cleaned.chars().any(char::is_control)
        || cleaned
            .split('/')
            .any(|seg| seg.is_empty() || matches!(seg, "." | ".."))
    {
        return Err(AppError::BadRequest(
            "Префикс пути S3 содержит недопустимые сегменты".into(),
        ));
    }
    Ok(format!("{cleaned}/"))
}

pub fn normalize_slug(raw: &str) -> Result<String, AppError> {
    let s = raw.trim().to_ascii_lowercase();
    let valid = (2..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-');
    if !valid {
        return Err(AppError::BadRequest(
            "Код хранилища: от 2 до 48 символов (строчная латиница, цифры и дефис)".into(),
        ));
    }
    Ok(s)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xE000 == 0x2000
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

async fn s3_client_for(request_url: &Url, timeout: Duration) -> anyhow::Result<reqwest::Client> {
    let host = request_url
        .host_str()
        .context("Отсутствует хост S3")?
        .to_owned();
    let port = request_url
        .port_or_known_default()
        .context("Неизвестный порт S3")?;
    let key = (host.clone(), port, timeout.as_secs().max(1));
    if let Some((built_at, cached)) = client_pool_lock().read().await.get(&key)
        && built_at.elapsed() < CLIENT_POOL_TTL
    {
        return Ok(cached.clone());
    }
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(Duration::from_secs(4), tokio::net::lookup_host((host.as_str(), port)))
            .await
            .context("Таймаут DNS-резолвинга S3")??
            .collect();
    ensure!(!addrs.is_empty(), "DNS не вернул IP-адрес для S3");
    if !allow_private_endpoints() && addrs.iter().any(|a| !is_public_ip(a.ip())) {
        anyhow::bail!("Адрес S3 указывает на приватную или локальную сеть");
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(12)
        .pool_idle_timeout(Duration::from_secs(90))
        .connect_timeout(Duration::from_secs(6))
        .timeout(timeout)
        .resolve_to_addrs(&host, &addrs)
        .build()?;
    let mut pool = client_pool_lock().write().await;
    if pool.len() > 64 {
        pool.retain(|_, (at, _)| at.elapsed() < CLIENT_POOL_TTL);
    }
    pool.insert(key, (Instant::now(), client.clone()));
    Ok(client)
}

fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() + 8);
    for &byte in input.as_bytes() {
        let keep = matches!(
            byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
        ) || (!encode_slash && byte == b'/');
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX_UPPER[(byte >> 4) as usize] as char);
            out.push(HEX_UPPER[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn hex_sha256(data: &[u8]) -> String {
    const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for &byte in digest.as_slice() {
        out.push(HEX_LOWER[(byte >> 4) as usize] as char);
        out.push(HEX_LOWER[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .expect("HMAC accepts arbitrary key length");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

fn sigv4_signing_key(secret: &str, date_stamp: &str, region: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{secret}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    hmac_sha256(&k_service, b"aws4_request")
}

fn sigv4_timestamps() -> (String, String) {
    let now = time::OffsetDateTime::now_utc();
    let date_stamp = format!(
        "{:04}{:02}{:02}",
        now.year(),
        now.month() as u8,
        now.day()
    );
    let amz_date = format!(
        "{}T{:02}{:02}{:02}Z",
        date_stamp,
        now.hour(),
        now.minute(),
        now.second()
    );
    (date_stamp, amz_date)
}

fn decrypt_secret(target: &StorageTarget) -> anyhow::Result<String> {
    let plain = oauth_secret::open(&target.secret_key_cipher, &secret_aad(target.id))
        .context("Не удалось расшифровать Secret Key S3 (проверьте AUTH_SETTINGS_KEY)")?;
    Ok(String::from_utf8(plain)?)
}

pub fn build_object_key(target: &StorageTarget, role: &str, kind: &str, storage_key: &str) -> String {
    let clean = storage_key.trim_start_matches('/');
    let prefix = target.key_prefix.as_str();
    match (role, kind) {
        ("backup", "release") => format!("{prefix}backups/releases/{clean}"),
        ("backup", "media") => format!("{prefix}backups/media/images/{clean}"),
        ("backup", "manifest") => format!("{prefix}backups/manifests/{clean}"),
        (_, "release") => format!("{prefix}releases/{clean}"),
        (_, "media") => format!("{prefix}media/images/{clean}"),
        _ => format!("{prefix}{clean}"),
    }
}

fn endpoint_parts(target: &StorageTarget, key: Option<&str>) -> anyhow::Result<(Url, String, String)> {
    let base = Url::parse(&target.endpoint_url)?;
    let scheme = base.scheme();
    let raw_host = base.host_str().context("Некорректный хост S3")?;
    let port_suffix = base.port().map_or_else(String::new, |p| format!(":{p}"));
    let base_path = base.path().trim_end_matches('/');

    let host_header = if target.path_style {
        format!("{raw_host}{port_suffix}")
    } else {
        format!("{}.{raw_host}{port_suffix}", target.bucket)
    };

    let raw_uri_path = if target.path_style {
        match key {
            Some(k) if !k.is_empty() => format!("{base_path}/{}/{}", target.bucket, k.trim_start_matches('/')),
            _ => format!("{base_path}/{}", target.bucket),
        }
    } else {
        match key {
            Some(k) if !k.is_empty() => format!("{base_path}/{}", k.trim_start_matches('/')),
            _ => {
                if base_path.is_empty() {
                    "/".to_owned()
                } else {
                    format!("{base_path}/")
                }
            }
        }
    };

    let canonical_uri = aws_uri_encode(&raw_uri_path, false);
    let full = if target.path_style {
        format!("{scheme}://{raw_host}{port_suffix}{canonical_uri}")
    } else {
        format!("{scheme}://{}.{raw_host}{port_suffix}{canonical_uri}", target.bucket)
    };
    let url = Url::parse(&full)?;
    Ok((url, host_header, canonical_uri))
}

fn canonical_query_string(params: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (aws_uri_encode(k, true), aws_uri_encode(v, true)))
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn build_signed_headers(
    target: &StorageTarget,
    secret_key: &str,
    method: &str,
    host_header: &str,
    canonical_uri: &str,
    query_params: &[(&str, &str)],
    payload_hash: &str,
) -> (String, String) {
    let (date_stamp, amz_date) = sigv4_timestamps();
    let canonical_query = canonical_query_string(query_params);
    let canonical_headers = format!(
        "host:{host_header}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
    );
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{date_stamp}/{}/s3/aws4_request", target.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex_sha256(canonical_request.as_bytes())
    );
    let key = sigv4_signing_key(secret_key, &date_stamp, &target.region);
    let signature: String = hmac_sha256(&key, string_to_sign.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let auth = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        target.access_key_id
    );
    (amz_date, auth)
}

pub fn presign_get_url(
    target: &StorageTarget,
    object_key: &str,
    expires_secs: u64,
    content_disposition: Option<&str>,
    content_type: Option<&str>,
) -> anyhow::Result<String> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let (date_stamp, amz_date) = sigv4_timestamps();
    let credential = format!(
        "{}/{date_stamp}/{}/s3/aws4_request",
        target.access_key_id, target.region
    );
    let expires_str = expires_secs.clamp(30, 86400).to_string();
    let mut params: Vec<(&str, &str)> = vec![
        ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
        ("X-Amz-Credential", &credential),
        ("X-Amz-Date", &amz_date),
        ("X-Amz-Expires", &expires_str),
        ("X-Amz-SignedHeaders", "host"),
    ];
    if let Some(cd) = content_disposition {
        params.push(("response-content-disposition", cd));
    }
    if let Some(ct) = content_type {
        params.push(("response-content-type", ct));
    }
    let canonical_query = canonical_query_string(&params);
    let canonical_headers = format!("host:{host_header}\n");
    let canonical_request = format!(
        "GET\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\nhost\nUNSIGNED-PAYLOAD"
    );
    let scope = format!("{date_stamp}/{}/s3/aws4_request", target.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex_sha256(canonical_request.as_bytes())
    );
    let key = sigv4_signing_key(&secret_key, &date_stamp, &target.region);
    let signature: String = hmac_sha256(&key, string_to_sign.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("{url}?{canonical_query}&X-Amz-Signature={signature}"))
}

pub async fn s3_put_object(
    target: &StorageTarget,
    object_key: &str,
    bytes: &[u8],
    content_type: &str,
) -> anyhow::Result<()> {
    s3_put_object_with_hash(target, object_key, bytes, content_type, None).await
}

async fn s3_put_object_with_hash(
    target: &StorageTarget,
    object_key: &str,
    bytes: &[u8],
    content_type: &str,
    precomputed_sha256: Option<&str>,
) -> anyhow::Result<()> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let client = s3_client_for(&url, Duration::from_secs(120)).await?;
    let payload_hash = match precomputed_sha256 {
        Some(h) if !h.is_empty() => h.to_owned(),
        _ => hex_sha256(bytes),
    };
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "PUT",
        &host_header,
        &canonical_uri,
        &[],
        &payload_hash,
    );
    let resp = client
        .put(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("authorization", &auth)
        .header(header::CONTENT_TYPE, content_type)
        .body(bytes.to_vec())
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(180).collect();
        anyhow::bail!("S3 PUT {} -> {} ({})", object_key, status, snippet);
    }
    Ok(())
}

pub async fn s3_get_bytes(
    target: &StorageTarget,
    object_key: &str,
) -> anyhow::Result<(Vec<u8>, Option<String>)> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let client = s3_client_for(&url, Duration::from_secs(90)).await?;
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "GET",
        &host_header,
        &canonical_uri,
        &[],
        EMPTY_SHA256,
    );
    let resp = client
        .get(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", EMPTY_SHA256)
        .header("authorization", &auth)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("S3 GET {} -> {}", object_key, resp.status());
    }
    if let Some(len) = resp.content_length()
        && len as usize > MAX_READ_BYTES
    {
        anyhow::bail!("Объект в S3 превышает лимит размера");
    }
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = resp.bytes().await?;
    ensure!(bytes.len() <= MAX_READ_BYTES, "Объект в S3 слишком велик");
    Ok((bytes.to_vec(), ct))
}

pub async fn s3_get_stream(target: &StorageTarget, object_key: &str) -> anyhow::Result<Response> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let client = s3_client_for(&url, Duration::from_secs(180)).await?;
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "GET",
        &host_header,
        &canonical_uri,
        &[],
        EMPTY_SHA256,
    );
    let resp = client
        .get(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", EMPTY_SHA256)
        .header("authorization", &auth)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("S3 GET stream {} -> {}", object_key, resp.status());
    }
    let len = resp.content_length();
    let etag = resp.headers().get(header::ETAG).cloned();
    let last_mod = resp.headers().get(header::LAST_MODIFIED).cloned();
    let stream = resp
        .bytes_stream()
        .map_err(|e| std::io::Error::other(e.to_string()));
    let mut builder = Response::builder().status(StatusCode::OK);
    if let Some(n) = len {
        builder = builder.header(header::CONTENT_LENGTH, n.to_string());
    }
    if let Some(tag) = etag {
        builder = builder.header(header::ETAG, tag);
    }
    if let Some(lm) = last_mod {
        builder = builder.header(header::LAST_MODIFIED, lm);
    }
    Ok(builder
        .body(Body::from_stream(stream))
        .map_err(anyhow::Error::from)?)
}

pub async fn s3_head_exists(target: &StorageTarget, object_key: &str) -> anyhow::Result<bool> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let client = s3_client_for(&url, Duration::from_secs(15)).await?;
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "HEAD",
        &host_header,
        &canonical_uri,
        &[],
        EMPTY_SHA256,
    );
    let resp = client
        .head(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", EMPTY_SHA256)
        .header("authorization", &auth)
        .send()
        .await?;
    Ok(resp.status().is_success())
}

pub async fn s3_delete_object(target: &StorageTarget, object_key: &str) -> anyhow::Result<()> {
    let secret_key = decrypt_secret(target)?;
    let (url, host_header, canonical_uri) = endpoint_parts(target, Some(object_key))?;
    let client = s3_client_for(&url, Duration::from_secs(20)).await?;
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "DELETE",
        &host_header,
        &canonical_uri,
        &[],
        EMPTY_SHA256,
    );
    let resp = client
        .delete(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", EMPTY_SHA256)
        .header("authorization", &auth)
        .send()
        .await?;
    if !resp.status().is_success() && resp.status() != StatusCode::NOT_FOUND {
        anyhow::bail!("S3 DELETE {} -> {}", object_key, resp.status());
    }
    Ok(())
}

pub async fn s3_list_bucket_probe(target: &StorageTarget) -> anyhow::Result<()> {
    let secret_key = decrypt_secret(target)?;
    let (mut url, host_header, canonical_uri) = endpoint_parts(target, None)?;
    let params = [("list-type", "2"), ("max-keys", "1")];
    let query_str = canonical_query_string(&params);
    url.set_query(Some(&query_str));
    let client = s3_client_for(&url, Duration::from_secs(15)).await?;
    let (amz_date, auth) = build_signed_headers(
        target,
        &secret_key,
        "GET",
        &host_header,
        &canonical_uri,
        &params,
        EMPTY_SHA256,
    );
    let resp = client
        .get(url)
        .header("host", &host_header)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", EMPTY_SHA256)
        .header("authorization", &auth)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(180).collect();
        anyhow::bail!("ListObjectsV2 -> {} ({})", status, snippet);
    }
    Ok(())
}

/// Real connectivity + Read/Write/Delete probe against a configured S3 target.
pub async fn test_target_rw(state: &AppState, target_id: Uuid) -> Result<i32, String> {
    let snap = fetch_snapshot_uncached(&state.db).await;
    let Some(target) = snap.target(target_id) else {
        return Err("Хранилище не найдено".into());
    };
    let started = Instant::now();
    let probe_key = format!(
        "{}_miropencart_probe_{}.txt",
        target.key_prefix,
        Uuid::now_v7()
    );
    let payload = format!("miropencart-s3-probe:{}", Uuid::now_v7());

    let run = async {
        s3_list_bucket_probe(target).await?;
        s3_put_object(target, &probe_key, payload.as_bytes(), "text/plain; charset=utf-8").await?;
        let (got, _) = s3_get_bytes(target, &probe_key).await?;
        ensure!(got == payload.as_bytes(), "Контрольное чтение из S3 вернуло иные байты");
        let _ = s3_delete_object(target, &probe_key).await;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    let latency_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    match run {
        Ok(()) => {
            let _ = sqlx::query(
                "UPDATE storage_targets
                 SET last_test_ok = TRUE, last_test_at = now(),
                     last_test_latency_ms = $2, last_test_error = '', updated_at = now()
                 WHERE id = $1",
            )
            .bind(target_id)
            .bind(latency_ms)
            .execute(&state.db)
            .await;
            invalidate_cache().await;
            Ok(latency_ms)
        }
        Err(err) => {
            let msg: String = err.to_string().chars().take(280).collect();
            let _ = sqlx::query(
                "UPDATE storage_targets
                 SET last_test_ok = FALSE, last_test_at = now(),
                     last_test_latency_ms = $2, last_test_error = $3, updated_at = now()
                 WHERE id = $1",
            )
            .bind(target_id)
            .bind(latency_ms)
            .bind(&msg)
            .execute(&state.db)
            .await;
            invalidate_cache().await;
            Err(msg)
        }
    }
}

/// Queue S3 sync & backup jobs for a newly uploaded release file inside its transaction.
pub async fn enqueue_release_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    file_id: Uuid,
    storage_key: &str,
    size_bytes: i64,
    sha256_hex: &str,
) -> Result<(), sqlx::Error> {
    let policy: Option<(bool, String, String, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT enabled, write_mode, backup_mode, backup_releases, primary_target_id
         FROM storage_policy WHERE id = 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some((enabled, write_mode, backup_mode, backup_releases, primary_target_id)) = policy else {
        return Ok(());
    };
    if !enabled {
        return Ok(());
    }
    let targets: Vec<(Uuid, String, bool, bool, bool)> = sqlx::query_as(
        "SELECT id, key_prefix, role_write, role_backup, use_for_releases
         FROM storage_targets
         WHERE enabled = TRUE
         ORDER BY priority ASC, created_at ASC",
    )
    .fetch_all(&mut **tx)
    .await?;

    let effective_primary = primary_target_id
        .filter(|pid| targets.iter().any(|(id, _, _, _, r)| id == pid && *r))
        .or_else(|| targets.iter().find(|(_, _, rw, _, r)| *rw && *r).map(|(id, ..)| *id));

    let clean = storage_key.trim_start_matches('/');
    let mut tids: Vec<Uuid> = Vec::new();
    let mut roles_out: Vec<String> = Vec::new();
    let mut obj_keys: Vec<String> = Vec::new();

    for (tid, prefix, role_write, role_backup, use_for_releases) in &targets {
        if !*use_for_releases {
            continue;
        }
        let mut roles: Vec<&'static str> = Vec::new();
        match write_mode.as_str() {
            "local_plus_primary_s3" | "primary_s3_only" => {
                if Some(*tid) == effective_primary {
                    roles.push("primary");
                }
            }
            "local_plus_all_write_s3" if *role_write => {
                roles.push(if Some(*tid) == effective_primary { "primary" } else { "mirror" });
            }
            _ => {}
        }
        if backup_mode == "all_backup_targets" && backup_releases && *role_backup {
            roles.push("backup");
        }
        for role in roles {
            tids.push(*tid);
            roles_out.push(role.to_owned());
            obj_keys.push(if role == "backup" {
                format!("{prefix}backups/releases/{clean}")
            } else {
                format!("{prefix}releases/{clean}")
            });
        }
    }

    if !tids.is_empty() {
        sqlx::query(
            "INSERT INTO storage_object_replicas
                (object_kind, object_id, storage_key, target_id, role, object_key, size_bytes, sha256_hex, state)
             SELECT 'release', $1, $2, tid, rl, okey, $3, $4, 'pending'
             FROM UNNEST($5::uuid[], $6::text[], $7::text[]) AS t(tid, rl, okey)
             ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO UPDATE
               SET object_key = excluded.object_key,
                   size_bytes = excluded.size_bytes,
                   sha256_hex = excluded.sha256_hex,
                   state = CASE
                     WHEN storage_object_replicas.state = 'synced' AND storage_object_replicas.sha256_hex = excluded.sha256_hex THEN 'synced'
                     ELSE 'pending'
                   END,
                   attempts = 0,
                   next_retry_at = now(),
                   updated_at = now()",
        )
        .bind(file_id)
        .bind(storage_key)
        .bind(size_bytes)
        .bind(sha256_hex)
        .bind(&tids)
        .bind(&roles_out)
        .bind(&obj_keys)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Queue S3 sync & backup jobs for one or more generated media image files (best-effort after commit).
pub async fn enqueue_media_files(state: &AppState, image_id: Uuid, filenames: &[String]) {
    let snap = load_snapshot(&state.db).await;
    if !snap.policy.enabled || filenames.is_empty() {
        return;
    }
    let write_targets = snap.write_targets_for("media");
    let backup_targets = snap.backup_targets_for("media");
    if write_targets.is_empty() && backup_targets.is_empty() {
        return;
    }
    let cap = filenames.len() * (write_targets.len() + backup_targets.len());
    let mut keys: Vec<String> = Vec::with_capacity(cap);
    let mut tids: Vec<Uuid> = Vec::with_capacity(cap);
    let mut roles: Vec<String> = Vec::with_capacity(cap);
    let mut obj_keys: Vec<String> = Vec::with_capacity(cap);
    for name in filenames {
        for (target, role) in &write_targets {
            keys.push(name.clone());
            tids.push(target.id);
            roles.push((*role).to_owned());
            obj_keys.push(build_object_key(target, role, "media", name));
        }
        for target in &backup_targets {
            keys.push(name.clone());
            tids.push(target.id);
            roles.push("backup".to_owned());
            obj_keys.push(build_object_key(target, "backup", "media", name));
        }
    }
    if !keys.is_empty() {
        let _ = sqlx::query(
            "INSERT INTO storage_object_replicas
                (object_kind, object_id, storage_key, target_id, role, object_key, state)
             SELECT 'media', $1, skey, tid, rl, okey, 'pending'
             FROM UNNEST($2::text[], $3::uuid[], $4::text[], $5::text[]) AS t(skey, tid, rl, okey)
             ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO UPDATE
               SET state = 'pending', attempts = 0, next_retry_at = now(), updated_at = now()",
        )
        .bind(image_id)
        .bind(&keys)
        .bind(&tids)
        .bind(&roles)
        .bind(&obj_keys)
        .execute(&state.db)
        .await;
        wake_worker();
    }
}

pub enum ReleaseFetch {
    Local(PathBuf),
    S3Target(StorageTarget, String),
}

pub async fn synced_release_targets(
    state: &AppState,
    storage_key: &str,
) -> Vec<(StorageTarget, String)> {
    let snap = load_snapshot(&state.db).await;
    if !snap.policy.enabled {
        return Vec::new();
    }
    let synced_rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT target_id, role, object_key
         FROM storage_object_replicas
         WHERE object_kind = 'release' AND storage_key = $1 AND state = 'synced'
         ORDER BY CASE role WHEN 'primary' THEN 0 WHEN 'mirror' THEN 1 ELSE 2 END",
    )
    .bind(storage_key)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let mut out = Vec::new();
    for candidate in snap.read_candidates_for("release") {
        if let Some((_, _, obj_key)) = synced_rows
            .iter()
            .find(|(tid, role, _)| *tid == candidate.id && role != "backup")
        {
            out.push((candidate.clone(), obj_key.clone()));
        }
    }
    // Fallback to backup replica only if no active write replica exists
    if out.is_empty() {
        for candidate in snap.read_candidates_for("release") {
            if let Some((_, _, obj_key)) = synced_rows.iter().find(|(tid, _, _)| *tid == candidate.id)
            {
                out.push((candidate.clone(), obj_key.clone()));
            }
        }
    }
    out
}

pub async fn release_available(state: &AppState, storage_key: &str, expected_size: i64) -> Option<ReleaseFetch> {
    let snap = load_snapshot(&state.db).await;
    let local_check = async {
        let path = crate::services::release_scanner::release_path(&state.config.release_dir, storage_key)
            .await
            .ok()?;
        let meta = tokio::fs::symlink_metadata(&path).await.ok()?;
        (meta.is_file() && meta.len() == expected_size as u64).then_some(path)
    };
    match snap.policy.serve_mode.as_str() {
        "local_only" => local_check.await.map(ReleaseFetch::Local),
        "local_first_then_s3" => {
            if let Some(p) = local_check.await {
                return Some(ReleaseFetch::Local(p));
            }
            synced_release_targets(state, storage_key)
                .await
                .into_iter()
                .next()
                .map(|(t, k)| ReleaseFetch::S3Target(t, k))
        }
        "s3_proxy" | "s3_redirect" => {
            if let Some((t, k)) = synced_release_targets(state, storage_key).await.into_iter().next() {
                Some(ReleaseFetch::S3Target(t, k))
            } else {
                local_check.await.map(ReleaseFetch::Local)
            }
        }
        _ => local_check.await.map(ReleaseFetch::Local),
    }
}

pub async fn read_release_bytes(
    state: &AppState,
    storage_key: &str,
    expected_size: i64,
    expected_sha256: &str,
) -> Option<Vec<u8>> {
    match release_available(state, storage_key, expected_size).await? {
        ReleaseFetch::Local(path) => {
            let bytes = tokio::fs::read(&path).await.ok()?;
            if bytes.len() == expected_size as usize && hex_sha256(&bytes).eq_ignore_ascii_case(expected_sha256) {
                Some(bytes)
            } else {
                None
            }
        }
        ReleaseFetch::S3Target(target, obj_key) => {
            if let Ok((bytes, _)) = s3_get_bytes(&target, &obj_key).await
                && bytes.len() == expected_size as usize
                && hex_sha256(&bytes).eq_ignore_ascii_case(expected_sha256)
            {
                return Some(bytes);
            }
            if let Ok(path) =
                crate::services::release_scanner::release_path(&state.config.release_dir, storage_key)
                    .await
                && let Ok(bytes) = tokio::fs::read(&path).await
                && bytes.len() == expected_size as usize
                && hex_sha256(&bytes).eq_ignore_ascii_case(expected_sha256)
            {
                return Some(bytes);
            }
            None
        }
    }
}

pub async fn read_release_for_scanner(state: &AppState, storage_key: &str, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    if let Ok(path) =
        crate::services::release_scanner::release_path(&state.config.release_dir, storage_key).await
    {
        let mut bytes = Vec::new();
        tokio::fs::File::open(path)
            .await?
            .take((max_bytes + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        return Ok(bytes);
    }
    for (target, obj_key) in synced_release_targets(state, storage_key).await {
        if let Ok((mut bytes, _)) = s3_get_bytes(&target, &obj_key).await {
            if bytes.len() > max_bytes {
                bytes.truncate(max_bytes + 1);
            }
            return Ok(bytes);
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
}

pub async fn release_redirect_url(
    state: &AppState,
    storage_key: &str,
    safe_filename: &str,
) -> Option<String> {
    let snap = load_snapshot(&state.db).await;
    if !snap.policy.enabled || snap.policy.serve_mode != "s3_redirect" {
        return None;
    }
    let (target, obj_key) = synced_release_targets(state, storage_key).await.into_iter().next()?;
    let clean_name: String = safe_filename
        .chars()
        .map(|c| if matches!(c, '"' | '\\' | '\r' | '\n') { '_' } else { c })
        .collect();
    let disp = format!("attachment; filename=\"{clean_name}\"");
    presign_get_url(&target, &obj_key, 120, Some(&disp), Some("application/zip")).ok()
}

pub fn media_content_type(filename: &str) -> &'static str {
    if filename.ends_with(".avif") {
        "image/avif"
    } else if filename.ends_with(".jpg") || filename.ends_with(".jpeg") {
        "image/jpeg"
    } else if filename.ends_with(".png") {
        "image/png"
    } else if filename.ends_with(".webp") {
        "image/webp"
    } else if filename.ends_with(".gif") {
        "image/gif"
    } else {
        "application/octet-stream"
    }
}

pub async fn synced_media_targets(state: &AppState, rel_filename: &str) -> Vec<(StorageTarget, String)> {
    let snap = load_snapshot(&state.db).await;
    if !snap.policy.enabled {
        return Vec::new();
    }
    let synced_rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT target_id, role, object_key
         FROM storage_object_replicas
         WHERE object_kind = 'media' AND storage_key = $1 AND state = 'synced'
         ORDER BY CASE role WHEN 'primary' THEN 0 WHEN 'mirror' THEN 1 ELSE 2 END",
    )
    .bind(rel_filename)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let mut out = Vec::new();
    for candidate in snap.read_candidates_for("media") {
        if let Some((_, _, obj_key)) = synced_rows
            .iter()
            .find(|(tid, role, _)| *tid == candidate.id && role != "backup")
        {
            out.push((candidate.clone(), obj_key.clone()));
        }
    }
    if out.is_empty() {
        for candidate in snap.read_candidates_for("media") {
            if let Some((_, _, obj_key)) = synced_rows.iter().find(|(tid, _, _)| *tid == candidate.id)
            {
                out.push((candidate.clone(), obj_key.clone()));
            }
        }
    }
    out
}

pub async fn serve_media_from_s3(state: &AppState, rel_filename: &str) -> Option<Response> {
    for (target, obj_key) in synced_media_targets(state, rel_filename).await {
        if let Ok(mut resp) = s3_get_stream(&target, &obj_key).await {
            let ct = media_content_type(rel_filename);
            let headers = resp.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
            return Some(resp);
        }
    }
    None
}

pub async fn try_media_s3_delivery(
    state: &AppState,
    rel_filename: &str,
    seo_disposition: Option<&str>,
) -> Option<Response> {
    let snap = load_snapshot(&state.db).await;
    if !snap.policy.enabled {
        return None;
    }
    match snap.policy.serve_mode.as_str() {
        "s3_redirect" => {
            let (target, obj_key) = synced_media_targets(state, rel_filename).await.into_iter().next()?;
            let mut cache_ttl = "public, max-age=300";
            let dest = if !target.public_base_url.is_empty() {
                cache_ttl = "public, max-age=31536000, immutable";
                format!(
                    "{}/{}",
                    target.public_base_url.trim_end_matches('/'),
                    aws_uri_encode(&obj_key, false)
                )
            } else {
                presign_get_url(
                    &target,
                    &obj_key,
                    600,
                    seo_disposition,
                    Some(media_content_type(rel_filename)),
                )
                .ok()?
            };
            let mut resp = Redirect::temporary(&dest).into_response();
            resp.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            if let Ok(val) = HeaderValue::from_str(cache_ttl) {
                resp.headers_mut().insert(header::CACHE_CONTROL, val);
            }
            Some(resp)
        }
        "s3_proxy" => {
            let mut resp = serve_media_from_s3(state, rel_filename).await?;
            if let Some(disp) = seo_disposition
                && let Ok(val) = HeaderValue::from_str(disp)
            {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
            }
            Some(resp)
        }
        _ => None,
    }
}

/// Scans all approved & pending releases and media images and enqueues missing replicas
/// matching the current `storage_policy` and `storage_targets`.
pub async fn backfill_policy_replicas(state: &AppState, include_backups: bool) -> anyhow::Result<i64> {
    let snap = fetch_snapshot_uncached(&state.db).await;
    if !snap.policy.enabled {
        return Ok(0);
    }
    let write_rel = snap.write_targets_for("release");
    let backup_rel = if include_backups {
        snap.backup_targets_for("release")
    } else {
        Vec::new()
    };
    let write_med = snap.write_targets_for("media");
    let backup_med = if include_backups {
        snap.backup_targets_for("media")
    } else {
        Vec::new()
    };

    let mut queued = 0i64;

    const CHUNK: usize = 1500;

    if !write_rel.is_empty() || !backup_rel.is_empty() {
        let rel_files: Vec<(Uuid, String, i64, String)> = sqlx::query_as(
            "SELECT f.id, f.storage_key, f.file_size_bytes, f.sha256_hex
             FROM module_release_files f
             UNION ALL
             SELECT r.id, r.storage_key, r.file_size_bytes, r.sha256_hex
             FROM module_releases r
             WHERE NOT EXISTS (SELECT 1 FROM module_release_files f WHERE f.release_id = r.id)",
        )
        .fetch_all(&state.db)
        .await?;

        let cap = rel_files.len() * (write_rel.len() + backup_rel.len());
        let mut oids = Vec::with_capacity(cap.min(CHUNK));
        let mut skeys = Vec::with_capacity(cap.min(CHUNK));
        let mut tids = Vec::with_capacity(cap.min(CHUNK));
        let mut roles = Vec::with_capacity(cap.min(CHUNK));
        let mut okeys = Vec::with_capacity(cap.min(CHUNK));
        let mut sizes = Vec::with_capacity(cap.min(CHUNK));
        let mut hashes = Vec::with_capacity(cap.min(CHUNK));

        for (fid, key, size, hash) in rel_files {
            for (target, role) in &write_rel {
                oids.push(fid);
                skeys.push(key.clone());
                tids.push(target.id);
                roles.push((*role).to_owned());
                okeys.push(build_object_key(target, role, "release", &key));
                sizes.push(size);
                hashes.push(hash.clone());
            }
            for target in &backup_rel {
                oids.push(fid);
                skeys.push(key.clone());
                tids.push(target.id);
                roles.push("backup".to_owned());
                okeys.push(build_object_key(target, "backup", "release", &key));
                sizes.push(size);
                hashes.push(hash.clone());
            }
            if oids.len() >= CHUNK {
                let res = sqlx::query(
                    "INSERT INTO storage_object_replicas
                        (object_kind, object_id, storage_key, target_id, role, object_key, size_bytes, sha256_hex, state)
                     SELECT 'release', oid, skey, tid, rl, okey, sz, sha, 'pending'
                     FROM UNNEST($1::uuid[], $2::text[], $3::uuid[], $4::text[], $5::text[], $6::bigint[], $7::text[])
                       AS t(oid, skey, tid, rl, okey, sz, sha)
                     ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO NOTHING",
                )
                .bind(&oids)
                .bind(&skeys)
                .bind(&tids)
                .bind(&roles)
                .bind(&okeys)
                .bind(&sizes)
                .bind(&hashes)
                .execute(&state.db)
                .await?;
                queued += res.rows_affected() as i64;
                oids.clear();
                skeys.clear();
                tids.clear();
                roles.clear();
                okeys.clear();
                sizes.clear();
                hashes.clear();
            }
        }
        if !oids.is_empty() {
            let res = sqlx::query(
                "INSERT INTO storage_object_replicas
                    (object_kind, object_id, storage_key, target_id, role, object_key, size_bytes, sha256_hex, state)
                 SELECT 'release', oid, skey, tid, rl, okey, sz, sha, 'pending'
                 FROM UNNEST($1::uuid[], $2::text[], $3::uuid[], $4::text[], $5::text[], $6::bigint[], $7::text[])
                   AS t(oid, skey, tid, rl, okey, sz, sha)
                 ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO NOTHING",
            )
            .bind(&oids)
            .bind(&skeys)
            .bind(&tids)
            .bind(&roles)
            .bind(&okeys)
            .bind(&sizes)
            .bind(&hashes)
            .execute(&state.db)
            .await?;
            queued += res.rows_affected() as i64;
        }
    }

    if !write_med.is_empty() || !backup_med.is_empty() {
        let images: Vec<(Uuid, String, bool, bool, bool, bool, Option<Vec<i32>>)> = sqlx::query_as(
            "SELECT id, extension, poster_ready, catalog_preview_480, catalog_preview_832,
                    social_preview_ready, filmstrip_widths
             FROM media_images",
        )
        .fetch_all(&state.db)
        .await?;

        let mut oids = Vec::with_capacity(CHUNK);
        let mut skeys = Vec::with_capacity(CHUNK);
        let mut tids = Vec::with_capacity(CHUNK);
        let mut roles = Vec::with_capacity(CHUNK);
        let mut okeys = Vec::with_capacity(CHUNK);

        for (id, ext, poster, p480, p832, social, filmstrip) in images {
            let mut names = vec![format!("{id}.{ext}")];
            if poster {
                names.push(format!("{id}-poster.avif"));
            }
            if p480 {
                names.push(format!("{id}-card-480.avif"));
            }
            if p832 {
                names.push(format!("{id}-card-832.avif"));
            }
            if social {
                names.push(format!("{id}-social.avif"));
            }
            for w in filmstrip.unwrap_or_default() {
                if w == 216 || w == 324 {
                    names.push(format!("{id}-card-{w}.avif"));
                }
            }
            for name in names {
                for (target, role) in &write_med {
                    oids.push(id);
                    skeys.push(name.clone());
                    tids.push(target.id);
                    roles.push((*role).to_owned());
                    okeys.push(build_object_key(target, role, "media", &name));
                }
                for target in &backup_med {
                    oids.push(id);
                    skeys.push(name.clone());
                    tids.push(target.id);
                    roles.push("backup".to_owned());
                    okeys.push(build_object_key(target, "backup", "media", &name));
                }
                if oids.len() >= CHUNK {
                    let res = sqlx::query(
                        "INSERT INTO storage_object_replicas
                            (object_kind, object_id, storage_key, target_id, role, object_key, state)
                         SELECT 'media', oid, skey, tid, rl, okey, 'pending'
                         FROM UNNEST($1::uuid[], $2::text[], $3::uuid[], $4::text[], $5::text[])
                           AS t(oid, skey, tid, rl, okey)
                         ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO NOTHING",
                    )
                    .bind(&oids)
                    .bind(&skeys)
                    .bind(&tids)
                    .bind(&roles)
                    .bind(&okeys)
                    .execute(&state.db)
                    .await?;
                    queued += res.rows_affected() as i64;
                    oids.clear();
                    skeys.clear();
                    tids.clear();
                    roles.clear();
                    okeys.clear();
                }
            }
        }
        if !oids.is_empty() {
            let res = sqlx::query(
                "INSERT INTO storage_object_replicas
                    (object_kind, object_id, storage_key, target_id, role, object_key, state)
                 SELECT 'media', oid, skey, tid, rl, okey, 'pending'
                 FROM UNNEST($1::uuid[], $2::text[], $3::uuid[], $4::text[], $5::text[])
                   AS t(oid, skey, tid, rl, okey)
                 ON CONFLICT (object_kind, object_id, storage_key, target_id, role) DO NOTHING",
            )
            .bind(&oids)
            .bind(&skeys)
            .bind(&tids)
            .bind(&roles)
            .bind(&okeys)
            .execute(&state.db)
            .await?;
            queued += res.rows_affected() as i64;
        }
    }

    if queued > 0 {
        wake_worker();
    }
    Ok(queued)
}

pub async fn run_backup_now(
    state: &AppState,
    trigger_kind: &str,
    actor_id: Option<Uuid>,
) -> anyhow::Result<Uuid> {
    let snap = fetch_snapshot_uncached(&state.db).await;
    ensure!(snap.policy.enabled, "S3-подсистема выключена в настройках площадки");
    ensure!(
        snap.policy.backup_mode != "off",
        "Резервное копирование в S3 выключено в политике"
    );
    let backup_targets: Vec<&StorageTarget> = snap
        .targets
        .iter()
        .filter(|t| t.enabled && t.role_backup)
        .collect();
    ensure!(
        !backup_targets.is_empty(),
        "Нет ни одного активного S3-хранилища с ролью «Резервные копии»"
    );

    let run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO storage_backup_runs (trigger_kind, started_by, status, targets_count)
         VALUES ($1, $2, 'running', $3)
         RETURNING id",
    )
    .bind(trigger_kind)
    .bind(actor_id)
    .bind(backup_targets.len() as i32)
    .fetch_one(&state.db)
    .await?;

    let queued = backfill_policy_replicas(state, true).await.unwrap_or(0);
    let (total_objects, uploaded_now, bytes_now, failed_now) = process_pending_batch(state, Some("backup"), 250).await;

    let mut manifest_key_saved = String::new();
    let mut manifest_errors = 0i32;

    if snap.policy.backup_db_manifest {
        let now = time::OffsetDateTime::now_utc();
        let day_dir = format!("{:04}-{:02}-{:02}", now.year(), now.month() as u8, now.day());
        let rel_manifest = format!("{day_dir}/{run_id}.json");

        let releases: Vec<(Uuid, Uuid, String, String, i64, String)> = sqlx::query_as(
            "SELECT f.id, r.module_id, r.version, f.storage_key, f.file_size_bytes, f.sha256_hex
             FROM module_release_files f
             JOIN module_releases r ON r.id = f.release_id
             ORDER BY f.id",
        )
        .fetch_all(&state.db)
        .await?;

        let media_rows: Vec<(Uuid, String, i64)> = sqlx::query_as(
            "SELECT id, extension, size_bytes FROM media_images ORDER BY id",
        )
        .fetch_all(&state.db)
        .await?;

        let manifest_json = serde_json::json!({
            "schema": "miropencart.storage_backup_manifest.v1",
            "run_id": run_id,
            "generated_at_unix": now.unix_timestamp(),
            "retention_days": snap.policy.backup_retention_days,
            "releases_count": releases.len(),
            "media_count": media_rows.len(),
            "releases": releases.into_iter().map(|(fid, mid, ver, skey, sz, sha)| serde_json::json!({
                "file_id": fid,
                "module_id": mid,
                "version": ver,
                "storage_key": skey,
                "size_bytes": sz,
                "sha256_hex": sha,
            })).collect::<Vec<_>>(),
            "media": media_rows.into_iter().map(|(id, ext, sz)| serde_json::json!({
                "image_id": id,
                "filename": format!("{id}.{ext}"),
                "size_bytes": sz,
            })).collect::<Vec<_>>(),
        });
        let payload = Arc::new(serde_json::to_vec_pretty(&manifest_json)?);
        let rel_ref = &rel_manifest;
        let put_results: Vec<Option<String>> = stream::iter(backup_targets.iter().map(|t| (*t).clone()).collect::<Vec<StorageTarget>>())
            .map(|target| {
                let bytes = Arc::clone(&payload);
                async move {
                    let obj_key = build_object_key(&target, "backup", "manifest", rel_ref);
                    if s3_put_object(&target, &obj_key, &bytes, "application/json; charset=utf-8")
                        .await
                        .is_ok()
                    {
                        Some(obj_key)
                    } else {
                        None
                    }
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;
        for res in put_results {
            if let Some(key) = res {
                if manifest_key_saved.is_empty() {
                    manifest_key_saved = key;
                }
            } else {
                manifest_errors += 1;
            }
        }
    }

    let already_synced: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM storage_object_replicas r
         JOIN storage_targets t ON t.id = r.target_id
         WHERE r.role = 'backup' AND r.state = 'synced' AND t.enabled AND t.role_backup",
    )
    .fetch_one(&state.db)
    .await
    .unwrap_or(0);
    let skipped_count = (already_synced as i32).saturating_sub(uploaded_now).max(0);

    let final_status = if failed_now > 0 || manifest_errors > 0 {
        if uploaded_now > 0 || !manifest_key_saved.is_empty() {
            "partial"
        } else {
            "failed"
        }
    } else {
        "completed"
    };

    let summary = format!(
        "В очередь: {queued}. Загружено за проход: {uploaded_now}, актуальных в S3: {skipped_count}, ошибок: {failed_now}. Манифест: {}",
        if manifest_key_saved.is_empty() { "не записан" } else { &manifest_key_saved }
    );

    let _ = sqlx::query(
        "UPDATE storage_backup_runs
         SET status = $2,
             total_objects = $3,
             uploaded_objects = $4,
             skipped_objects = $5,
             failed_objects = $6,
             bytes_transferred = $7,
             manifest_key = $8,
             summary = $9,
             finished_at = now()
         WHERE id = $1",
    )
    .bind(run_id)
    .bind(final_status)
    .bind(total_objects + skipped_count)
    .bind(uploaded_now)
    .bind(skipped_count)
    .bind(failed_now + manifest_errors)
    .bind(bytes_now)
    .bind(&manifest_key_saved)
    .bind(&summary)
    .execute(&state.db)
    .await;

    let _ = sqlx::query("UPDATE storage_policy SET last_auto_backup_at = now() WHERE id = 1")
        .execute(&state.db)
        .await;

    Ok(run_id)
}

async fn read_local_object_bytes(
    state: &AppState,
    kind: &str,
    storage_key: &str,
) -> Option<Vec<u8>> {
    match kind {
        "release" => {
            let path =
                crate::services::release_scanner::release_path(&state.config.release_dir, storage_key)
                    .await
                    .ok()?;
            tokio::fs::read(&path).await.ok()
        }
        "media" => {
            if storage_key.contains('/') || storage_key.contains("..") || storage_key.contains('\\') {
                return None;
            }
            let path = state.config.media_dir.join("images").join(storage_key);
            tokio::fs::read(&path).await.ok()
        }
        _ => None,
    }
}

async fn read_any_source_bytes(
    state: &AppState,
    snap: &StorageSnapshot,
    kind: &str,
    storage_key: &str,
) -> anyhow::Result<Vec<u8>> {
    if let Some(local) = read_local_object_bytes(state, kind, storage_key).await {
        return Ok(local);
    }
    let existing: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT target_id, object_key
         FROM storage_object_replicas
         WHERE object_kind = $1 AND storage_key = $2 AND state = 'synced'",
    )
    .bind(kind)
    .bind(storage_key)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    for (tid, obj_key) in existing {
        if let Some(target) = snap.target(tid)
            && target.enabled
            && let Ok((bytes, _)) = s3_get_bytes(target, &obj_key).await
        {
            return Ok(bytes);
        }
    }
    anyhow::bail!("Исходный файл отсутствует на диске и в синхронизированных S3 ({kind}:{storage_key})")
}

async fn maybe_evict_local_cache(
    state: &AppState,
    snap: &StorageSnapshot,
    kind: &str,
    object_id: Uuid,
    storage_key: &str,
) {
    if !snap.policy.enabled
        || !snap.policy.local_cache_evict_after_sync
        || snap.policy.write_mode != "primary_s3_only"
    {
        return;
    }
    let Some(primary) = snap.primary_target(kind) else {
        return;
    };
    // Evict local copy only when primary is synced AND no pending/uploading primary or mirror siblings remain.
    let ready_to_evict: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM storage_object_replicas
            WHERE object_kind = $1 AND object_id = $2 AND storage_key = $3
              AND target_id = $4 AND role = 'primary' AND state = 'synced'
        ) AND NOT EXISTS(
            SELECT 1 FROM storage_object_replicas
            WHERE object_kind = $1 AND object_id = $2 AND storage_key = $3
              AND role IN ('primary', 'mirror') AND state IN ('pending', 'uploading', 'failed')
        )",
    )
    .bind(kind)
    .bind(object_id)
    .bind(storage_key)
    .bind(primary.id)
    .fetch_one(&state.db)
    .await
    .unwrap_or(false);
    if !ready_to_evict {
        return;
    }
    if kind == "release" {
        // Never remove a local release file while security scanning is still pending.
        let scan_done: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM module_release_files f
                JOIN module_releases r ON r.id = f.release_id
                WHERE f.id = $1 AND r.security_scan_status <> 'pending'
            )",
        )
        .bind(object_id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(false);
        if !scan_done {
            return;
        }
        if let Ok(path) =
            crate::services::release_scanner::release_path(&state.config.release_dir, storage_key)
                .await
        {
            let _ = tokio::fs::remove_file(path).await;
        }
    } else if kind == "media"
        && !storage_key.contains('/')
        && !storage_key.contains("..")
    {
        let path: PathBuf = Path::new(&state.config.media_dir)
            .join("images")
            .join(storage_key);
        let _ = tokio::fs::remove_file(path).await;
    }
}

pub async fn process_pending_batch(
    state: &AppState,
    only_role: Option<&str>,
    limit: i64,
) -> (i32, i32, i64, i32) {
    let snap = Arc::new(fetch_snapshot_uncached(&state.db).await);
    if !snap.policy.enabled {
        return (0, 0, 0, 0);
    }
    let _ = sqlx::query(
        "UPDATE storage_object_replicas
         SET state = 'pending', updated_at = now()
         WHERE state = 'uploading' AND updated_at < now() - interval '15 minutes'",
    )
    .execute(&state.db)
    .await;

    let rows: Vec<(String, Uuid, String, Uuid, String, String, String, i32)> = sqlx::query_as(
        "WITH picked AS (
             SELECT object_kind, object_id, storage_key, target_id, role
             FROM storage_object_replicas
             WHERE state IN ('pending', 'failed')
               AND next_retry_at <= now()
               AND ($1::text IS NULL OR role = $1)
             ORDER BY CASE role WHEN 'primary' THEN 0 WHEN 'mirror' THEN 1 ELSE 2 END,
                      next_retry_at ASC
             FOR UPDATE SKIP LOCKED
             LIMIT $2
         )
         UPDATE storage_object_replicas r
         SET state = 'uploading', updated_at = now()
         FROM picked p
         WHERE r.object_kind = p.object_kind
           AND r.object_id = p.object_id
           AND r.storage_key = p.storage_key
           AND r.target_id = p.target_id
           AND r.role = p.role
         RETURNING r.object_kind, r.object_id, r.storage_key, r.target_id,
                   r.role, r.object_key, r.sha256_hex, r.attempts",
    )
    .bind(only_role)
    .bind(limit)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let total = rows.len() as i32;
    let mut uploaded = 0i32;
    let mut bytes_total = 0i64;
    let mut failed = 0i32;

    // Deduplicate local/S3 source reads and SHA-256 hashing across primary/mirror/backup targets in the same batch.
    let mut source_cells: std::collections::HashMap<
        (String, String),
        Arc<tokio::sync::OnceCell<Result<(Bytes, String), String>>>,
    > = std::collections::HashMap::new();
    for (kind, _, storage_key, _, _, _, _, _) in &rows {
        source_cells
            .entry((kind.clone(), storage_key.clone()))
            .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()));
    }

    let mut results = futures_util::stream::iter(rows.into_iter().map(
        |(kind, object_id, storage_key, target_id, role, object_key, expected_hash, attempts)| {
            let st = state.clone();
            let snap_ref = Arc::clone(&snap);
            let cell = source_cells
                .get(&(kind.clone(), storage_key.clone()))
                .cloned()
                .unwrap_or_else(|| Arc::new(tokio::sync::OnceCell::new()));
            async move {
                let Some(target) = snap_ref.target(target_id).filter(|t| t.enabled) else {
                    let _ = sqlx::query(
                        "UPDATE storage_object_replicas
                         SET state = 'pending', updated_at = now()
                         WHERE object_kind = $1 AND object_id = $2 AND storage_key = $3
                           AND target_id = $4 AND role = $5",
                    )
                    .bind(&kind)
                    .bind(object_id)
                    .bind(&storage_key)
                    .bind(target_id)
                    .bind(&role)
                    .execute(&st.db)
                    .await;
                    return (0i32, 0i64, 0i32);
                };
                let ct = if kind == "release" {
                    "application/zip"
                } else {
                    media_content_type(&storage_key)
                };
                let transfer = async {
                    let loaded = cell
                        .get_or_init(|| async {
                            match read_any_source_bytes(&st, &snap_ref, &kind, &storage_key).await {
                                Ok(raw) => {
                                    let actual_hash = hex_sha256(&raw);
                                    Ok((Bytes::from(raw), actual_hash))
                                }
                                Err(err) => Err(err.to_string()),
                            }
                        })
                        .await;
                    let (bytes, actual_hash) = match loaded {
                        Ok((b, h)) => (b.clone(), h.clone()),
                        Err(msg) => anyhow::bail!("{msg}"),
                    };
                    if !expected_hash.is_empty() && !actual_hash.eq_ignore_ascii_case(&expected_hash) {
                        anyhow::bail!("Несовпадение SHA-256 при чтении {storage_key}");
                    }
                    s3_put_object_with_hash(target, &object_key, &bytes, ct, Some(&actual_hash)).await?;
                    Ok::<(usize, String), anyhow::Error>((bytes.len(), actual_hash))
                }
                .await;

                match transfer {
                    Ok((len, hash)) => {
                        let _ = sqlx::query(
                            "UPDATE storage_object_replicas
                             SET state = 'synced',
                                 size_bytes = $6,
                                 sha256_hex = CASE WHEN sha256_hex = '' THEN $7 ELSE sha256_hex END,
                                 last_error = '',
                                 synced_at = now(),
                                 updated_at = now()
                             WHERE object_kind = $1 AND object_id = $2 AND storage_key = $3
                               AND target_id = $4 AND role = $5",
                        )
                        .bind(&kind)
                        .bind(object_id)
                        .bind(&storage_key)
                        .bind(target_id)
                        .bind(&role)
                        .bind(len as i64)
                        .bind(&hash)
                        .execute(&st.db)
                        .await;
                        maybe_evict_local_cache(&st, &snap_ref, &kind, object_id, &storage_key).await;
                        (1, len as i64, 0)
                    }
                    Err(err) => {
                        let next_attempts = attempts.saturating_add(1);
                        let delay = RETRY_DELAYS_SECS
                            .get((next_attempts - 1).max(0) as usize)
                            .copied()
                            .unwrap_or(14400);
                        let msg: String = err.to_string().chars().take(280).collect();
                        let _ = sqlx::query(
                            "UPDATE storage_object_replicas
                             SET state = 'failed',
                                 attempts = $6,
                                 next_retry_at = now() + make_interval(secs => $7::double precision),
                                 last_error = $8,
                                 updated_at = now()
                             WHERE object_kind = $1 AND object_id = $2 AND storage_key = $3
                               AND target_id = $4 AND role = $5",
                        )
                        .bind(&kind)
                        .bind(object_id)
                        .bind(&storage_key)
                        .bind(target_id)
                        .bind(&role)
                        .bind(next_attempts)
                        .bind(delay as f64)
                        .bind(&msg)
                        .execute(&st.db)
                        .await;
                        (0, 0, 1)
                    }
                }
            }
        },
    ))
    .buffer_unordered(6);

    while let Some((ok_cnt, bytes_len, err_cnt)) = results.next().await {
        uploaded += ok_cnt;
        bytes_total += bytes_len;
        failed += err_cnt;
    }
    (total, uploaded, bytes_total, failed)
}

pub async fn worker(state: AppState) {
    tokio::time::sleep(Duration::from_secs(4)).await;
    let notify = wake_handle().clone();
    let mut backup_tick = Instant::now();
    loop {
        let _ = process_pending_batch(&state, None, WORKER_BATCH).await;

        if backup_tick.elapsed() >= Duration::from_secs(600) {
            backup_tick = Instant::now();
            let due_auto: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM storage_policy
                    WHERE id = 1
                      AND enabled = TRUE
                      AND backup_mode <> 'off'
                      AND (last_auto_backup_at IS NULL
                           OR last_auto_backup_at + make_interval(hours => backup_interval_hours) <= now())
                )",
            )
            .fetch_one(&state.db)
            .await
            .unwrap_or(false);
            if due_auto
                && let Err(err) = run_backup_now(&state, "scheduled", None).await
            {
                tracing::warn!(%err, "Scheduled S3 backup skipped/failed");
            }
        }

        tokio::select! {
            _ = notify.notified() => {},
            _ = tokio::time::sleep(Duration::from_secs(12)) => {},
        }
    }
}
