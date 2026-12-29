//! Real Web Push (RFC 8291 `aes128gcm` + RFC 8292 VAPID `ES256`) engine
//! built cleanly on `ring` + `hmac` + `sha2` + `reqwest` HTTP/2 keep-alive pool.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::stream::{self, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::header;
use ring::{
    aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral},
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde::Serialize;
use sha2::Sha256;
use tokio::sync::{Notify, RwLock};
use url::Url;
use uuid::Uuid;

use crate::{services::oauth_secret, state::AppState};

const VAPID_AAD: &str = "miropencart/webpush-vapid/v1";
const CLIENT_TTL: Duration = Duration::from_secs(120);
const RETRY_DELAYS_SECS: [i64; 5] = [20, 90, 300, 1200, 3600];
const WORKER_BATCH: i64 = 32;

static PUSH_SETTINGS_CACHE: OnceLock<RwLock<Option<(Instant, Arc<PushRuntimeConfig>)>>> =
    OnceLock::new();
static PUSH_CLIENT_POOL: OnceLock<RwLock<HashMap<(String, u16), (Instant, reqwest::Client)>>> =
    OnceLock::new();
static PUSH_WAKE: OnceLock<Arc<Notify>> = OnceLock::new();

fn settings_lock() -> &'static RwLock<Option<(Instant, Arc<PushRuntimeConfig>)>> {
    PUSH_SETTINGS_CACHE.get_or_init(|| RwLock::new(None))
}

fn push_client_pool() -> &'static RwLock<HashMap<(String, u16), (Instant, reqwest::Client)>> {
    PUSH_CLIENT_POOL.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn wake_worker() {
    PUSH_WAKE
        .get_or_init(|| Arc::new(Notify::new()))
        .notify_one();
}

pub async fn invalidate_settings_cache() {
    let mut guard = settings_lock().write().await;
    *guard = None;
}

#[derive(Clone, Debug)]
pub struct PushRuntimeConfig {
    pub generation: i64,
    pub pwa_install_prompt: bool,
    pub web_push_enabled: bool,
    pub vapid_subject: String,
    pub vapid_public_key: String,
    pub vapid_pkcs8_der: Vec<u8>,
    pub daily_broadcast_limit: i16,
    pub default_quiet_start: i16,
    pub default_quiet_end: i16,
}

impl PushRuntimeConfig {
    pub fn ready(&self) -> bool {
        self.web_push_enabled
            && !self.vapid_public_key.is_empty()
            && !self.vapid_pkcs8_der.is_empty()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct WebPushPayload {
    pub title: String,
    pub body: String,
    pub url: String,
    pub tag: String,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge_count: Option<i64>,
}

fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(salt)
        .expect("HMAC accepts any key size");
    mac.update(ikm);
    mac.finalize().into_bytes().into()
}

fn hkdf_expand(prk: &[u8; 32], info: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len);
    let mut t = Vec::new();
    let mut counter: u8 = 1;
    while out.len() < out_len {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(prk)
            .expect("HMAC accepts any key size");
        mac.update(&t);
        mac.update(info);
        mac.update(&[counter]);
        t = mac.finalize().into_bytes().to_vec();
        out.extend_from_slice(&t);
        counter = counter.wrapping_add(1);
    }
    out.truncate(out_len);
    out
}

/// Generate a fresh P-256 ECDSA VAPID keypair returning `(public_key_b64u, pkcs8_der)`.
pub fn generate_vapid_keypair() -> anyhow::Result<(String, Vec<u8>)> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| anyhow::anyhow!("Не удалось сгенерировать VAPID-ключ P-256"))?;
    let pair = EcdsaKeyPair::from_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        pkcs8.as_ref(),
        &rng,
    )
    .map_err(|_| anyhow::anyhow!("Не удалось разобрать PKCS#8 VAPID-ключа"))?;
    let pub_b64 = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
    Ok((pub_b64, pkcs8.as_ref().to_vec()))
}

/// Validate a browser PushSubscription endpoint strictly against SSRF (HTTPS only, public DNS/IP).
pub async fn validate_and_client_for(endpoint: &str) -> anyhow::Result<(Url, reqwest::Client)> {
    let trimmed = endpoint.trim();
    ensure!(
        !trimmed.is_empty() && trimmed.len() <= 2048,
        "Некорректная длина endpoint Web Push"
    );
    let url = Url::parse(trimmed).context("Некорректный URL Web Push")?;
    ensure!(url.scheme() == "https", "Web Push требует протокол https://");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "URL Web Push не должен содержать учётные данные"
    );
    let host = url
        .host_str()
        .context("Отсутствует хост Web Push endpoint")?
        .to_owned();
    let port = url
        .port_or_known_default()
        .context("Неизвестный порт Web Push")?;

    if let Some((built_at, cached)) = push_client_pool().read().await.get(&(host.clone(), port))
        && built_at.elapsed() < CLIENT_TTL
    {
        return Ok((url, cached.clone()));
    }

    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(Duration::from_secs(4), tokio::net::lookup_host((host.as_str(), port)))
            .await
            .context("Таймаут DNS Web Push")??
            .collect();
    ensure!(!addrs.is_empty(), "DNS не вернул IP для Web Push");
    if addrs.iter().any(|a| !is_public_ip(a.ip())) {
        anyhow::bail!("Заблокирован локальный/приватный адрес Web Push");
    }

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(15))
        .resolve_to_addrs(&host, &addrs)
        .build()?;

    let mut guard = push_client_pool().write().await;
    if guard.len() > 64 {
        guard.retain(|_, (at, _)| at.elapsed() < CLIENT_TTL);
    }
    guard.insert((host, port), (Instant::now(), client.clone()));
    Ok((url, client))
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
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
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            a & 0xE000 == 0x2000
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

pub fn validate_subscription_keys(p256dh_b64: &str, auth_b64: &str) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let p256dh = URL_SAFE_NO_PAD
        .decode(p256dh_b64.trim().trim_end_matches('='))
        .context("Некорректный ключ p256dh")?;
    ensure!(
        p256dh.len() == 65 && p256dh[0] == 0x04,
        "Ожидается uncompressed P-256 точка (65 байт)"
    );
    let auth = URL_SAFE_NO_PAD
        .decode(auth_b64.trim().trim_end_matches('='))
        .context("Некорректный ключ auth")?;
    ensure!(auth.len() == 16, "Ожидается 16-байтный auth secret");
    Ok((p256dh, auth))
}

/// Encrypt Web Push JSON payload according to RFC 8291 (`Content-Encoding: aes128gcm`).
pub fn encrypt_aes128gcm(
    ua_public: &[u8],
    auth_secret: &[u8],
    plaintext: &[u8],
) -> anyhow::Result<Vec<u8>> {
    ensure!(ua_public.len() == 65 && ua_public[0] == 0x04, "Bad UA public key");
    ensure!(auth_secret.len() == 16, "Bad auth secret");
    ensure!(plaintext.len() <= 3800, "Payload Web Push превышает безопасный лимит 3.8 КБ");

    let rng = SystemRandom::new();
    let as_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| anyhow::anyhow!("ECDH keygen failed"))?;
    let as_pub = as_priv
        .compute_public_key()
        .map_err(|_| anyhow::anyhow!("ECDH compute_public_key failed"))?;
    let as_pub_bytes = as_pub.as_ref().to_vec();
    ensure!(as_pub_bytes.len() == 65, "Unexpected ephemeral pubkey len");

    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, ua_public);
    let shared_secret: [u8; 32] = agree_ephemeral(as_priv, &peer_pub, |shared| {
        let mut buf = [0u8; 32];
        let copy_len = shared.len().min(32);
        buf[..copy_len].copy_from_slice(&shared[..copy_len]);
        buf
    })
    .map_err(|_| anyhow::anyhow!("ECDH agreement failed"))?;

    // PRK_key = HKDF-Extract(salt = auth_secret, IKM = shared_secret)
    let prk_key = hkdf_extract(auth_secret, &shared_secret);
    let mut key_info = Vec::with_capacity(14 + 65 + 65);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(&as_pub_bytes);
    let ikm = hkdf_expand(&prk_key, &key_info, 32);

    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| anyhow::anyhow!("RNG salt failed"))?;
    let prk = hkdf_extract(&salt, &ikm);

    let cek_vec = hkdf_expand(&prk, b"Content-Encoding: aes128gcm\0", 16);
    let nonce_vec = hkdf_expand(&prk, b"Content-Encoding: nonce\0", 12);
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| anyhow::anyhow!("Nonce len mismatch"))?;

    let key = LessSafeKey::new(
        UnboundKey::new(&AES_128_GCM, &cek_vec)
            .map_err(|_| anyhow::anyhow!("AES-128-GCM key setup failed"))?,
    );

    let mut record = Vec::with_capacity(plaintext.len() + 1 + 16);
    record.extend_from_slice(plaintext);
    record.push(0x02); // Last record delimiter (RFC 8291 §2)
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_arr),
        Aad::empty(),
        &mut record,
    )
    .map_err(|_| anyhow::anyhow!("AES-128-GCM seal failed"))?;

    // Content header: salt (16) || rs (4 BE = 4096) || idlen (1 = 65) || as_public (65)
    let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + record.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(65u8);
    body.extend_from_slice(&as_pub_bytes);
    body.extend_from_slice(&record);
    Ok(body)
}

/// Build RFC 8292 `Authorization: vapid t=..., k=...` header value for endpoint origin.
pub fn build_vapid_auth_header(
    cfg: &PushRuntimeConfig,
    endpoint_url: &Url,
) -> anyhow::Result<String> {
    let origin = format!(
        "{}://{}{}",
        endpoint_url.scheme(),
        endpoint_url.host_str().context("Missing VAPID aud host")?,
        endpoint_url
            .port()
            .map_or_else(String::new, |p| format!(":{p}"))
    );
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let exp = now + 12 * 3600;
    let hdr_b64 = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = serde_json::json!({
        "aud": origin,
        "exp": exp,
        "sub": cfg.vapid_subject,
    });
    let claims_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims)?);
    let signing_input = format!("{hdr_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let pair = EcdsaKeyPair::from_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &cfg.vapid_pkcs8_der,
        &rng,
    )
    .map_err(|_| anyhow::anyhow!("Некорректный PKCS#8 ключ VAPID"))?;
    let sig = pair
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| anyhow::anyhow!("Не удалось подписать VAPID JWT"))?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("vapid t={signing_input}.{sig_b64}, k={}", cfg.vapid_public_key))
}

pub async fn load_runtime_config(db: &sqlx::PgPool) -> Arc<PushRuntimeConfig> {
    if let Some((at, cached)) = settings_lock().read().await.as_ref()
        && at.elapsed() < Duration::from_secs(5)
    {
        return Arc::clone(cached);
    }

    let row: Option<(i64, bool, bool, String, String, Vec<u8>, i16, i16, i16)> = sqlx::query_as(
        "SELECT generation, pwa_install_prompt, web_push_enabled, vapid_subject,
                vapid_public_key, vapid_private_pkcs8_enc, daily_broadcast_limit,
                default_quiet_start, default_quiet_end
         FROM site_push_settings WHERE id = 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    let (generation, install_on, push_on, mut subject, mut db_pub, db_enc, limit, q_start, q_end) = row
        .unwrap_or((
            1,
            true,
            true,
            "mailto:support@miropencart.ru".to_owned(),
            String::new(),
            Vec::new(),
            3,
            22,
            9,
        ));

    if let Ok(env_sub) = std::env::var("VAPID_SUBJECT")
        && !env_sub.trim().is_empty()
    {
        subject = env_sub.trim().to_owned();
    }

    let mut pkcs8_der = Vec::new();
    if let (Ok(env_pub), Ok(env_priv)) = (
        std::env::var("VAPID_PUBLIC_KEY"),
        std::env::var("VAPID_PRIVATE_PKCS8_B64"),
    ) && !env_pub.trim().is_empty()
        && !env_priv.trim().is_empty()
        && let Ok(decoded) = URL_SAFE_NO_PAD.decode(env_priv.trim().trim_end_matches('='))
    {
        db_pub = env_pub.trim().to_owned();
        pkcs8_der = decoded;
    } else if !db_enc.is_empty()
        && let Ok(plain) = oauth_secret::open(&db_enc, VAPID_AAD)
    {
        pkcs8_der = plain;
    }

    let cfg = Arc::new(PushRuntimeConfig {
        generation,
        pwa_install_prompt: install_on,
        web_push_enabled: push_on,
        vapid_subject: subject,
        vapid_public_key: db_pub,
        vapid_pkcs8_der: pkcs8_der,
        daily_broadcast_limit: limit,
        default_quiet_start: q_start,
        default_quiet_end: q_end,
    });

    let mut guard = settings_lock().write().await;
    *guard = Some((Instant::now(), Arc::clone(&cfg)));
    cfg
}

/// Ensure sealed VAPID keys exist in `site_push_settings` when `AUTH_SETTINGS_KEY` is configured.
pub async fn ensure_or_rotate_vapid_keys(
    db: &sqlx::PgPool,
    actor_id: Option<Uuid>,
    force_rotate: bool,
) -> anyhow::Result<String> {
    ensure!(
        oauth_secret::configured(),
        "Для автогенерации VAPID-ключей задайте AUTH_SETTINGS_KEY в .env (или укажите VAPID_PUBLIC_KEY / VAPID_PRIVATE_PKCS8_B64 напрямую)"
    );
    if !force_rotate {
        let existing: Option<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT vapid_public_key, vapid_private_pkcs8_enc FROM site_push_settings WHERE id = 1",
        )
        .fetch_optional(db)
        .await?;
        if let Some((pub_k, enc)) = existing
            && !pub_k.is_empty()
            && !enc.is_empty()
        {
            return Ok(pub_k);
        }
    }
    let (pub_k, pkcs8) = generate_vapid_keypair()?;
    let sealed = oauth_secret::seal(&pkcs8, VAPID_AAD)?;
    sqlx::query(
        "UPDATE site_push_settings
         SET vapid_public_key = $1,
             vapid_private_pkcs8_enc = $2,
             generation = generation + 1,
             updated_at = now(),
             updated_by = $3
         WHERE id = 1",
    )
    .bind(&pub_k)
    .bind(sealed)
    .bind(actor_id)
    .execute(db)
    .await?;
    invalidate_settings_cache().await;
    Ok(pub_k)
}

#[derive(Debug)]
enum SendOutcome {
    Sent,
    Gone(String),
    Retryable(String),
}

async fn send_single_push(
    cfg: &PushRuntimeConfig,
    endpoint: &str,
    p256dh_b64: &str,
    auth_b64: &str,
    payload: &WebPushPayload,
    ttl_secs: i32,
    urgency: &str,
) -> SendOutcome {
    let Ok((ua_pub, auth_sec)) = validate_subscription_keys(p256dh_b64, auth_b64) else {
        return SendOutcome::Gone("Повреждены ключи подписки (p256dh/auth)".into());
    };
    let json_bytes = match serde_json::to_vec(payload) {
        Ok(b) => b,
        Err(e) => return SendOutcome::Gone(e.to_string()),
    };
    let encrypted = match encrypt_aes128gcm(&ua_pub, &auth_sec, &json_bytes) {
        Ok(b) => b,
        Err(e) => return SendOutcome::Gone(e.to_string()),
    };
    let (url, client) = match validate_and_client_for(endpoint).await {
        Ok(v) => v,
        Err(_) => return SendOutcome::Retryable("Не удалось проверить адрес Web Push".into()),
    };
    let auth_hdr = match build_vapid_auth_header(cfg, &url) {
        Ok(v) => v,
        Err(_) => return SendOutcome::Retryable("Не удалось подписать Web Push".into()),
    };
    let resp = match client
        .post(url)
        .header(header::AUTHORIZATION, auth_hdr)
        .header(header::CONTENT_ENCODING, "aes128gcm")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("TTL", ttl_secs.clamp(1, 2_419_200).to_string())
        .header("Urgency", urgency)
        .body(encrypted)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return SendOutcome::Retryable(e.without_url().to_string()),
    };

    let status = resp.status();
    if status.is_success() {
        SendOutcome::Sent
    } else if status.as_u16() == 404 || status.as_u16() == 410 {
        SendOutcome::Gone(format!("Push endpoint отозван браузером ({status})"))
    } else if status.as_u16() == 400 || status.as_u16() == 403 {
        // The endpoint is controlled by a subscriber. Never persist its response body.
        SendOutcome::Retryable(format!("Push rejected {status}"))
    } else {
        SendOutcome::Retryable(format!("Push шлюз вернул HTTP {status}"))
    }
}

fn in_quiet_hours_local(utc_minute: i32, tz_offset_min: i16, q_start: i16, q_end: i16) -> bool {
    let total_mins = utc_minute + tz_offset_min as i32;
    let local_hour = ((total_mins.rem_euclid(1440)) / 60) as i16;
    if q_start == q_end {
        false
    } else if q_start < q_end {
        local_hour >= q_start && local_hour < q_end
    } else {
        local_hour >= q_start || local_hour < q_end
    }
}

pub async fn process_outbox_batch(state: &AppState) -> usize {
    let cfg = load_runtime_config(&state.db).await;
    if !cfg.ready() {
        return 0;
    }
    let _ = sqlx::query(
        "UPDATE web_push_outbox
         SET state = 'pending', next_retry_at = now()
         WHERE state = 'sending' AND next_retry_at < now()",
    )
    .execute(&state.db)
    .await;

    // Keep leases uncommitted until sqlx has decoded the whole batch.
    // In particular, a bare 180 in COALESCE promotes the i16 offset to int4.
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            tracing::warn!(%error, "Cannot begin Web Push batch");
            return 0;
        }
    };
    let rows = match sqlx::query(
        "WITH expired AS (
             SELECT id FROM web_push_outbox
             WHERE state IN ('pending','failed') AND attempts < 6 AND next_retry_at<=now()
               AND created_at + make_interval(secs=>ttl_secs) <= now()
             ORDER BY next_retry_at,id LIMIT 128 FOR UPDATE SKIP LOCKED
         ), discarded AS (
             UPDATE web_push_outbox SET state='skipped',last_error='Истёк срок доставки'
             WHERE id IN (SELECT id FROM expired)
         ), picked AS (
             SELECT o0.id
             FROM web_push_outbox o0
             JOIN web_push_subscriptions s0 ON s0.id = o0.subscription_id
             WHERE push_allowed(o0.user_id,o0.category) AND s0.user_id=o0.user_id AND o0.state IN ('pending', 'failed')
               AND o0.attempts < 6
               AND o0.created_at + make_interval(secs=>o0.ttl_secs) > now()
               AND o0.next_retry_at <= now()
               AND s0.revoked_at IS NULL
               AND (o0.reminder_key IS NULL OR current_reminder(o0.reminder_key,o0.user_id))
             ORDER BY CASE o0.urgency WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END,
                      o0.next_retry_at ASC, o0.id
             FOR UPDATE OF o0 SKIP LOCKED
             LIMIT $1
         )
         UPDATE web_push_outbox o
         SET state = 'sending', next_retry_at = now() + interval '5 minutes'
         FROM picked p
         JOIN web_push_outbox o2 ON o2.id = p.id
         JOIN web_push_subscriptions s ON s.id = o2.subscription_id
         LEFT JOIN user_notification_prefs pref ON pref.user_id = o2.user_id
         WHERE o.id = p.id
         RETURNING o.id, o.subscription_id, o.category, o.urgency,
                   o.title, o.body, o.url, o.tag, o.ttl_secs - floor(extract(epoch FROM now()-o.created_at))::int, o.is_broadcast, o.attempts,
                   s.endpoint, s.p256dh, s.auth_secret,
                   COALESCE(pref.quiet_hours_enabled, TRUE),
                   COALESCE(pref.quiet_start_hour, $2),
                   COALESCE(pref.quiet_end_hour, $3),
                   COALESCE(pref.timezone_offset_min, 180::smallint),
                   CASE
                     WHEN o.is_broadcast THEN (
                       SELECT count(*)::bigint FROM web_push_outbox b
                       WHERE b.user_id = o.user_id AND b.is_broadcast = TRUE
                         AND b.state = 'sent' AND b.sent_at >= now() - interval '24 hours'
                     )
                     ELSE 0::bigint
                   END,
                   (
                     SELECT count(*)::bigint FROM user_notifications u
                     WHERE u.user_id = o.user_id AND u.read_at IS NULL AND u.dismissed_at IS NULL
                   )",
    )
    .bind(WORKER_BATCH)
    .bind(cfg.default_quiet_start)
    .bind(cfg.default_quiet_end)
    .try_map(|row: sqlx::postgres::PgRow| { use sqlx::Row; Ok((row.try_get::<Uuid,_>(0)?,row.try_get::<Uuid,_>(1)?,row.try_get::<String,_>(2)?,row.try_get::<String,_>(3)?,row.try_get::<String,_>(4)?,row.try_get::<String,_>(5)?,row.try_get::<String,_>(6)?,row.try_get::<String,_>(7)?,row.try_get::<i32,_>(8)?,row.try_get::<bool,_>(9)?,row.try_get::<i32,_>(10)?,row.try_get::<String,_>(11)?,row.try_get::<String,_>(12)?,row.try_get::<String,_>(13)?,row.try_get::<bool,_>(14)?,row.try_get::<i16,_>(15)?,row.try_get::<i16,_>(16)?,row.try_get::<i16,_>(17)?,row.try_get::<i64,_>(18)?,row.try_get::<i64,_>(19)?)) })
    .fetch_all(&mut *tx)
    .await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "Cannot claim Web Push batch");
            return 0;
        }
    };
    if let Err(error) = tx.commit().await {
        tracing::error!(%error, "Cannot commit Web Push batch");
        return 0;
    }

    let count = rows.len();
    let now = time::OffsetDateTime::now_utc();
    let utc_minute = i32::from(now.hour()) * 60 + i32::from(now.minute());

    stream::iter(rows.into_iter().map(
        |(
            id,
            sub_id,
            category,
            urgency,
            title,
            body,
            url,
            tag,
            ttl_secs,
            is_broadcast,
            attempts,
            endpoint,
            p256dh,
            auth_secret,
            quiet_on,
            q_start,
            q_end,
            tz_off,
            sent_today,
            unread_total,
        )| {
            let st = state.clone();
            let cfg_ref = Arc::clone(&cfg);
            async move {
                // Respect quiet hours for non-urgent / broadcast notifications
                if is_broadcast
                    && urgency != "high"
                    && quiet_on
                    && in_quiet_hours_local(utc_minute, tz_off, q_start, q_end)
                {
                    let _ = sqlx::query(
                        "UPDATE web_push_outbox
                         SET state = 'pending', next_retry_at = now() + interval '30 minutes'
                         WHERE id = $1",
                    )
                    .bind(id)
                    .execute(&st.db)
                    .await;
                    return;
                }

                // Anti-spam cap for broadcasts per user per 24h (computed inside claim CTE)
                if is_broadcast && sent_today >= cfg_ref.daily_broadcast_limit as i64 {
                    let _ = sqlx::query(
                        "UPDATE web_push_outbox
                         SET state = 'skipped', last_error = 'Дневной лимит промо/объявлений'
                         WHERE id = $1",
                    )
                    .bind(id)
                    .execute(&st.db)
                    .await;
                    return;
                }

                let payload = WebPushPayload {
                    title,
                    body,
                    url,
                    tag,
                    category,
                    badge_count: Some(unread_total),
                };

                match send_single_push(
                    &cfg_ref,
                    &endpoint,
                    &p256dh,
                    &auth_secret,
                    &payload,
                    ttl_secs,
                    &urgency,
                )
                .await
                {
                    SendOutcome::Sent => {
                        let _ = sqlx::query(
                            "WITH out_upd AS (
                                UPDATE web_push_outbox
                                SET state = 'sent', sent_at = now(), last_error = ''
                                WHERE id = $1
                             )
                             UPDATE web_push_subscriptions
                             SET fail_count = 0, last_error = '', last_success_at = now()
                             WHERE id = $2",
                        )
                        .bind(id)
                        .bind(sub_id)
                        .execute(&st.db)
                        .await;
                    }
                    SendOutcome::Gone(reason) => {
                        let _ = sqlx::query(
                            "WITH out_upd AS (
                                UPDATE web_push_outbox
                                SET state = 'skipped', last_error = $3
                                WHERE id = $1
                             )
                             UPDATE web_push_subscriptions
                             SET revoked_at = now(), last_error = $3
                             WHERE id = $2",
                        )
                        .bind(id)
                        .bind(sub_id)
                        .bind(&reason)
                        .execute(&st.db)
                        .await;
                    }
                    SendOutcome::Retryable(err) => {
                        let next_attempts = attempts.saturating_add(1);
                        let short: String = err.chars().take(240).collect();
                        if next_attempts >= 6 {
                            let _ = sqlx::query(
                                "WITH out_upd AS (
                                    UPDATE web_push_outbox
                                    SET state = 'failed', attempts = $3, last_error = $4
                                    WHERE id = $1
                                 )
                                 UPDATE web_push_subscriptions
                                 SET fail_count = fail_count + 1, last_error = $4
                                 WHERE id = $2",
                            )
                            .bind(id)
                            .bind(sub_id)
                            .bind(next_attempts)
                            .bind(&short)
                            .execute(&st.db)
                            .await;
                        } else {
                            let delay = RETRY_DELAYS_SECS
                                .get((next_attempts - 1).max(0) as usize)
                                .copied()
                                .unwrap_or(3600);
                            let _ = sqlx::query(
                                "UPDATE web_push_outbox
                                 SET state = 'failed', attempts = $2,
                                     next_retry_at = now() + make_interval(secs => $3::double precision),
                                     last_error = $4
                                 WHERE id = $1",
                            )
                            .bind(id)
                            .bind(next_attempts)
                            .bind(delay as f64)
                            .bind(&short)
                            .execute(&st.db)
                            .await;
                        }
                    }
                }
            }
        },
    ))
    .buffer_unordered(8)
    .collect::<Vec<()>>()
    .await;

    count
}

pub async fn worker(state: AppState) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    if oauth_secret::configured() && std::env::var("VAPID_PUBLIC_KEY").is_err()
        && sqlx::query_scalar::<_,bool>("SELECT web_push_enabled AND vapid_public_key='' FROM site_push_settings WHERE id=1").fetch_one(&state.db).await.unwrap_or(false)
        && let Err(error)=ensure_or_rotate_vapid_keys(&state.db,None,false).await {
        tracing::warn!(%error,"Push key initialization failed");
    }
    let notify = PUSH_WAKE.get_or_init(|| Arc::new(Notify::new())).clone();
    loop {
        let processed = process_outbox_batch(&state).await;
        if processed >= WORKER_BATCH as usize {
            continue;
        }
        tokio::select! {
            _ = notify.notified() => {},
            _ = tokio::time::sleep(Duration::from_secs(10)) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_vapid_p256_and_encrypts_aes128gcm_record() {
        let (pub_b64, pkcs8) = generate_vapid_keypair().expect("vapid keypair");
        let pub_raw = URL_SAFE_NO_PAD.decode(&pub_b64).expect("base64url pub");
        assert_eq!(pub_raw.len(), 65);
        assert_eq!(pub_raw[0], 0x04);
        assert!(!pkcs8.is_empty());

        let mut auth = [0u8; 16];
        auth.copy_from_slice(b"0123456789abcdef");
        let body = encrypt_aes128gcm(&pub_raw, &auth, r#"{"title":"Привет"}"#.as_bytes())
            .expect("aes128gcm encrypt");
        // 16 salt + 4 rs + 1 idlen + 65 pubkey + encrypted payload + 1 delim + 16 tag
        assert!(body.len() > 86 + 17);
        assert_eq!(u32::from_be_bytes([body[16], body[17], body[18], body[19]]), 4096);
        assert_eq!(body[20], 65);
        assert_eq!(body[21], 0x04);
    }

    #[test]
    fn quiet_hours_handles_midnight_wrap() {
        // UTC 20:00 + 180 min (MSK) = 23:00 -> inside [22..9)
        assert!(in_quiet_hours_local(20 * 60, 180, 22, 9));
        // UTC 12:00 + 180 min (MSK) = 15:00 -> outside [22..9)
        assert!(!in_quiet_hours_local(12 * 60, 180, 22, 9));
        assert!(in_quiet_hours_local(16 * 60 + 30, 330, 22, 9));
        assert!(!in_quiet_hours_local(16 * 60 + 29, 330, 22, 9));
        // Equal start/end disables quiet window
        assert!(!in_quiet_hours_local(20 * 60, 180, 9, 9));
    }
}
