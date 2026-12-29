//! Automated GitHub / GitLab Releases synchronization for OpenCart module archives.
//!
//! Security properties:
//! - Strictly allowlisted HTTPS hosts (`api.github.com`, `github.com`,
//!   `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `gitlab.com`).
//! - Redirects are disabled on the HTTP client and validated hop-by-hop (max 2 hops)
//!   against the same host allowlist.
//! - Private repository PATs and webhook secrets are AES-256-GCM sealed at rest via
//!   `oauth_secret` and never returned in listings or logs.
//! - Incoming webhooks are verified in constant time (GitHub `X-Hub-Signature-256`
//!   HMAC-SHA256; GitLab `X-Gitlab-Token`).
//! - Every downloaded `.ocmod.zip` passes in-memory `release_scanner::scan_zip_bytes`;
//!   packages with critical findings are automatically quarantined and never auto-published.

use std::time::Duration;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Html,
};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::{
    auth::require_same_origin,
    downloads::{self, Archive, MAX_UPLOAD},
    media::{clean_editor_html, seller_id},
};
use crate::{
    error::AppError,
    services::{docs_markup, oauth_secret, release_scanner},
    state::AppState,
};

type HmacSha256 = Hmac<Sha256>;

const MAX_API_JSON_BYTES: usize = 1024 * 1024;
const MAX_DOC_MARKDOWN_BYTES: usize = 60_000;
const MAX_SYNC_DOC_FILES: usize = 10;
const ALLOWED_RELEASE_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "raw.githubusercontent.com",
    "gitlab.com",
];

static VCS_HTTP: std::sync::LazyLock<Option<reqwest::Client>> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .pool_max_idle_per_host(4)
        .user_agent("MirOpenCart/1.0 release-sync")
        .build()
        .ok()
});

fn vcs_client() -> Result<&'static reqwest::Client, AppError> {
    VCS_HTTP
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("vcs_sync HTTP client unavailable").into())
}

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}

fn storage_aad(hook_id: Uuid, kind: &str) -> String {
    format!("module-vcs-sync:{hook_id}:{kind}")
}

fn generate_webhook_secret() -> Result<String, AppError> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|_| anyhow::anyhow!("CSPRNG unavailable"))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn valid_provider(provider: &str) -> bool {
    matches!(provider, "github" | "gitlab")
}

pub(crate) fn valid_repo_slug(provider: &str, slug: &str) -> bool {
    let trimmed = slug.trim();
    if !(3..=200).contains(&trimmed.len()) {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    let max_segments = if provider == "gitlab" { 3 } else { 2 };
    if parts.len() < 2 || parts.len() > max_segments {
        return false;
    }
    parts.iter().all(|seg| {
        (1..=80).contains(&seg.len())
            && *seg != "."
            && *seg != ".."
            && !seg.contains("..")
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    })
}

pub(crate) fn valid_asset_glob(glob: &str) -> bool {
    let g = glob.trim();
    (4..=120).contains(&g.len())
        && g.ends_with(".zip")
        && !g.starts_with('.')
        && !g.contains("..")
        && g.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'*'))
}

pub(crate) fn valid_docs_path(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.len() > 120 || trimmed.contains("..") || trimmed.contains('\\') {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 3 {
        return false;
    }
    parts.iter().all(|seg| {
        (1..=60).contains(&seg.len())
            && *seg != "."
            && *seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    })
}

pub(crate) fn doc_slug_from_path(rel_path: &str) -> String {
    let lower = rel_path.trim().to_ascii_lowercase();
    if lower == "readme.md" || lower == "readme" {
        return "install-and-setup".into();
    }
    let stem = lower.trim_end_matches(".markdown").trim_end_matches(".md");
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 72 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "doc-page".into()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn extract_markdown_title(md: &str, rel_path: &str) -> String {
    for line in md.lines().take(24) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("# ")
            .or_else(|| trimmed.strip_prefix("## "))
        {
            let clean: String = rest
                .trim()
                .trim_end_matches('#')
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(140)
                .collect();
            if clean.chars().count() >= 3 {
                return clean;
            }
        }
    }
    let lower = rel_path.to_ascii_lowercase();
    if lower == "readme.md" {
        return "Инструкция по установке и настройке".into();
    }
    let base = rel_path
        .rsplit('/')
        .next()
        .unwrap_or(rel_path)
        .trim_end_matches(".md")
        .trim_end_matches(".MD")
        .replace(['-', '_'], " ");
    let mut chars = base.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str())
            .chars()
            .take(140)
            .collect(),
        None => "Документация".into(),
    }
}

pub(crate) fn glob_matches(pattern: &str, name: &str) -> bool {
    let pat = pattern.to_ascii_lowercase();
    let hay = name.to_ascii_lowercase();
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return hay == pat;
    }
    if !hay.starts_with(parts[0]) || !hay.ends_with(parts[parts.len() - 1]) {
        return false;
    }
    let mut cursor = parts[0].len();
    let end_limit = hay.len().saturating_sub(parts[parts.len() - 1].len());
    if cursor > end_limit {
        return false;
    }
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() {
            continue;
        }
        let Some(pos) = hay[cursor..end_limit].find(part) else {
            return false;
        };
        cursor += pos + part.len();
    }
    true
}

pub(crate) fn is_allowed_release_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > 2048
    {
        return false;
    }
    url.host_str()
        .is_some_and(|h| ALLOWED_RELEASE_HOSTS.contains(&h.to_ascii_lowercase().as_str()))
}

pub(crate) fn verify_github_signature(secret: &str, signature_header: &str, body: &[u8]) -> bool {
    let Some(hex_sig) = signature_header.trim().strip_prefix("sha256=") else {
        return false;
    };
    if hex_sig.len() != 64 || !hex_sig.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let mut provided = [0u8; 32];
    for (idx, pair) in hex_sig.as_bytes().chunks_exact(2).enumerate() {
        let Ok(s) = std::str::from_utf8(pair) else {
            return false;
        };
        let Ok(byte) = u8::from_str_radix(s, 16) else {
            return false;
        };
        provided[idx] = byte;
    }
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected = mac.finalize().into_bytes();
    bool::from(expected.as_slice().ct_eq(&provided))
}

pub(crate) fn verify_gitlab_token(secret: &str, provided: &str) -> bool {
    let a = secret.as_bytes();
    let b = provided.trim().as_bytes();
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

fn sanitize_release_version(tag: &str) -> Option<String> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let clean: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(40)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn sanitize_release_filename(raw: &str, fallback_ver: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(110)
        .collect();
    let candidate = clean.trim_start_matches('.');
    if candidate.ends_with(".zip") && candidate.len() >= 5 {
        candidate.to_owned()
    } else {
        format!("release-{fallback_ver}.ocmod.zip")
    }
}

fn merge_changelog_entry(existing: &str, version: &str, notes: &str) -> String {
    let heading = format!("## v{version}");
    if existing.contains(&heading) {
        return existing.to_owned();
    }
    let clean_notes: String = notes.replace('\0', "").trim().chars().take(4_000).collect();
    let entry = if clean_notes.is_empty() {
        format!("{heading}\n- Релиз синхронизирован из Git-репозитория и проверен автосканером.")
    } else {
        format!("{heading}\n{clean_notes}")
    };
    let merged = if existing.trim().is_empty() {
        entry
    } else {
        format!("{entry}\n\n{}", existing.trim())
    };
    merged.chars().take(32_000).collect()
}

#[derive(Deserialize)]
pub struct UpsertVcsInput {
    module_id: Uuid,
    provider: String,
    repo_slug: String,
    #[serde(default = "default_glob")]
    asset_glob: String,
    #[serde(default)]
    is_private: bool,
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default = "default_enabled")]
    enabled: bool,
    #[serde(default = "default_enabled")]
    sync_docs: bool,
    #[serde(default = "default_docs_path")]
    docs_path: String,
}

fn default_glob() -> String {
    "*.ocmod.zip".into()
}

fn default_enabled() -> bool {
    true
}

fn default_docs_path() -> String {
    "docs".into()
}

#[derive(Deserialize)]
pub struct TriggerSyncInput {
    module_id: Uuid,
}

pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&state, &headers).await?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', s.id,
            'module_id', s.module_id,
            'module_title', m.title,
            'module_slug', m.slug,
            'provider', s.provider,
            'repo_slug', s.repo_slug,
            'asset_glob', s.asset_glob,
            'is_private', s.is_private,
            'has_token', s.token_ciphertext IS NOT NULL,
            'webhook_path', '/webhooks/releases/' || s.provider || '/' || s.id::text,
            'sync_docs', s.sync_docs,
            'docs_path', s.docs_path,
            'last_docs_count', s.last_docs_count,
            'last_docs_synced_at', s.last_docs_synced_at,
            'last_tag', s.last_tag,
            'last_status', s.last_status,
            'last_scan_status', s.last_scan_status,
            'last_synced_at', s.last_synced_at,
            'enabled', s.enabled
         )
         FROM module_vcs_sync s
         JOIN modules m ON m.id = s.module_id
         WHERE s.seller_id = $1
         ORDER BY s.updated_at DESC
         LIMIT 50",
    )
    .bind(seller)
    .fetch_all(&state.db)
    .await?;
    Ok(super::session::no_store(Json(json!({ "links": rows }))))
}

#[derive(sqlx::FromRow)]
struct VcsFragRow {
    module_id: Uuid,
    module_title: String,
    provider: String,
    repo_slug: String,
    asset_glob: String,
    sync_docs: bool,
    docs_path: String,
    last_docs_count: i32,
    last_tag: Option<String>,
    last_status: String,
    last_scan_status: Option<String>,
}

pub async fn fragment(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let seller = seller_id(&state, &headers).await?;
    let rows: Vec<VcsFragRow> = sqlx::query_as(
        "SELECT
            s.module_id,
            m.title AS module_title,
            s.provider,
            s.repo_slug,
            s.asset_glob,
            s.sync_docs,
            coalesce(s.docs_path, 'docs') AS docs_path,
            coalesce(s.last_docs_count, 0)::int4 AS last_docs_count,
            s.last_tag,
            coalesce(s.last_status, '') AS last_status,
            s.last_scan_status
         FROM module_vcs_sync s
         JOIN modules m ON m.id = s.module_id
         WHERE s.seller_id = $1
         ORDER BY s.updated_at DESC
         LIMIT 50",
    )
    .bind(seller)
    .fetch_all(&state.db)
    .await?;
    let mut out =
        String::from(r#"<ul id="import-vcs-list" class="space-y-2 text-sm" data-vcs-list>"#);
    for link in rows {
        let mut label = format!(
            "{} · {} {} ({})",
            link.module_title,
            link.provider.to_ascii_uppercase(),
            link.repo_slug,
            link.asset_glob
        );
        if let Some(tag) = link.last_tag.as_deref().filter(|t| !t.is_empty()) {
            let status_txt = link
                .last_scan_status
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&link.last_status);
            label.push_str(&format!(" · {tag} [{status_txt}]"));
        }
        if link.sync_docs {
            let dpath = if link.docs_path.trim().is_empty() {
                "docs"
            } else {
                link.docs_path.trim()
            };
            label.push_str(&format!(" · Доки ({dpath}): {} стр.", link.last_docs_count));
        }
        let mid = link.module_id;
        out.push_str(&format!(
            r#"<li class="border-t py-2 flex flex-wrap items-center gap-2 wrap-anywhere"><span>{}</span><button type="button" class="admin-link" data-vcs-sync-module="{mid}">Проверить последний тег</button><button type="button" class="admin-link" data-vcs-docs-module="{mid}">Импортировать README + docs/</button></li>"#,
            super::transfers::esc_html(&label),
        ));
    }
    out.push_str("</ul>");
    Ok(super::session::no_store(Html(out)))
}

pub async fn upsert(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<UpsertVcsInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = seller_id(&state, &headers).await?;
    let provider = input.provider.trim().to_ascii_lowercase();
    let repo_slug = input.repo_slug.trim().to_owned();
    let asset_glob = input.asset_glob.trim().to_owned();
    let docs_path = input.docs_path.trim().trim_matches('/').to_owned();

    if !valid_provider(&provider) {
        return Err(bad("Поддерживаются только GitHub и GitLab."));
    }
    if !valid_repo_slug(&provider, &repo_slug) {
        return Err(bad("Укажите репозиторий в формате owner/repo."));
    }
    if !valid_asset_glob(&asset_glob) {
        return Err(bad(
            "Шаблон файла должен заканчиваться на .zip (например, *.ocmod.zip).",
        ));
    }
    if !valid_docs_path(&docs_path) {
        return Err(bad(
            "Укажите корректную папку документации внутри репозитория (например, docs).",
        ));
    }
    if !oauth_secret::configured() {
        return Err(bad(
            "Настройте AUTH_SETTINGS_KEY на сервере для хранения секретов.",
        ));
    }
    let owns_module: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM modules WHERE id = $1 AND seller_id = $2 AND origin_kind<>'curated_oss')")
            .bind(input.module_id)
            .bind(seller)
            .fetch_one(&state.db)
            .await?;
    if !owns_module {
        return Err(AppError::Forbidden);
    }

    let hook_id = Uuid::now_v7();
    let webhook_secret = generate_webhook_secret()?;
    let webhook_ciphertext =
        oauth_secret::seal(webhook_secret.as_bytes(), &storage_aad(hook_id, "webhook"))?;
    let token_ciphertext = match input.access_token.as_deref().map(str::trim) {
        Some(tok) if !tok.is_empty() => {
            if tok.len() > 256 || tok.chars().any(char::is_control) {
                return Err(bad("Проверьте формат токена доступа (до 256 символов)."));
            }
            Some(oauth_secret::seal(
                tok.as_bytes(),
                &storage_aad(hook_id, "token"),
            )?)
        }
        _ => None,
    };

    if input.is_private && token_ciphertext.is_none() {
        return Err(bad(
            "Для приватного репозитория укажите токен при каждом сохранении.",
        ));
    }
    let stored_id: Uuid = sqlx::query_scalar(
        "INSERT INTO module_vcs_sync(
            id, seller_id, module_id, provider, repo_slug, asset_glob,
            is_private, token_ciphertext, webhook_secret_ciphertext, enabled,
            sync_docs, docs_path, last_status
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'configured')
         ON CONFLICT (module_id) DO UPDATE SET
            id = EXCLUDED.id,
            provider = EXCLUDED.provider,
            repo_slug = EXCLUDED.repo_slug,
            asset_glob = EXCLUDED.asset_glob,
            is_private = EXCLUDED.is_private,
            seller_id = EXCLUDED.seller_id, token_ciphertext = EXCLUDED.token_ciphertext,
            last_tag = '', last_scan_status = '', last_synced_at = NULL,
            webhook_secret_ciphertext = EXCLUDED.webhook_secret_ciphertext,
            enabled = EXCLUDED.enabled,
            sync_docs = EXCLUDED.sync_docs,
            docs_path = EXCLUDED.docs_path,
            updated_at = now()
         RETURNING id",
    )
    .bind(hook_id)
    .bind(seller)
    .bind(input.module_id)
    .bind(&provider)
    .bind(&repo_slug)
    .bind(&asset_glob)
    .bind(input.is_private)
    .bind(&token_ciphertext)
    .bind(&webhook_ciphertext)
    .bind(input.enabled)
    .bind(input.sync_docs)
    .bind(&docs_path)
    .fetch_one(&state.db)
    .await?;

    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "id": stored_id,
        "webhook_path": format!("/webhooks/releases/{provider}/{stored_id}"),
        "webhook_secret": webhook_secret,
        "sync_docs": input.sync_docs,
        "docs_path": docs_path,
    }))))
}

async fn fetch_json_bounded(
    client: &reqwest::Client,
    url: &str,
    bearer_token: Option<&str>,
    provider: &str,
) -> Result<Value, AppError> {
    if !is_allowed_release_url(url) {
        return Err(AppError::Forbidden);
    }
    let mut req = client.get(url).header("Accept", "application/json");
    if let Some(tok) = bearer_token {
        if provider == "gitlab" {
            req = req.header("PRIVATE-TOKEN", tok);
        } else {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
    }
    let mut res = req
        .send()
        .await
        .map_err(|_| bad("Не удалось связаться с API репозитория."))?;
    if !res.status().is_success() {
        return Err(bad(
            "Репозиторий или последний релиз недоступны (проверьте права и тег).",
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| bad("Ошибка чтения ответа API репозитория."))?
    {
        if buf.len() + chunk.len() > MAX_API_JSON_BYTES {
            return Err(bad("Слишком большой ответ от API репозитория."));
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|_| bad("Некорректный JSON ответа релиза."))
}

async fn download_release_zip(
    client: &reqwest::Client,
    initial_url: &str,
    bearer_token: Option<&str>,
    provider: &str,
) -> Result<Bytes, AppError> {
    let mut current_url = initial_url.to_owned();
    for hop in 0..=2 {
        if !is_allowed_release_url(&current_url) {
            return Err(AppError::Forbidden);
        }
        let mut req = client.get(&current_url);
        if hop == 0 {
            let origin = if provider == "github" {
                "https://api.github.com/"
            } else {
                "https://gitlab.com/"
            };
            if bearer_token.is_some() && !current_url.starts_with(origin) {
                return Err(AppError::Forbidden);
            }
            if provider == "github" {
                req = req.header("Accept", "application/octet-stream");
                if let Some(tok) = bearer_token {
                    req = req.header("Authorization", format!("Bearer {tok}"));
                }
            } else if let Some(tok) = bearer_token {
                req = req.header("PRIVATE-TOKEN", tok);
            }
        }
        let mut res = req
            .send()
            .await
            .map_err(|_| bad("Не удалось скачать архив релиза."))?;
        if res.status().is_redirection() {
            if hop == 2 {
                return Err(bad("Слишком много перенаправлений при скачивании релиза."));
            }
            let Some(loc) = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(bad("Пустое перенаправление при скачивании релиза."));
            };
            let base = url::Url::parse(&current_url).map_err(|_| AppError::Forbidden)?;
            let next = base.join(loc).map_err(|_| AppError::Forbidden)?;
            if !is_allowed_release_url(next.as_str()) {
                return Err(AppError::Forbidden);
            }
            current_url = next.into();
            continue;
        }
        if !res.status().is_success() {
            return Err(bad("Архив релиза недоступен для скачивания."));
        }
        let mut buf = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|_| bad("Ошибка при чтении архива релиза."))?
        {
            if buf.len() + chunk.len() > MAX_UPLOAD {
                return Err(bad("Архив релиза превышает 32 МиБ."));
            }
            buf.extend_from_slice(&chunk);
        }
        if !buf.starts_with(b"PK\x03\x04") {
            return Err(bad("Скачанный файл не является корректным ZIP-архивом."));
        }
        return Ok(Bytes::from(buf));
    }
    Err(bad("Не удалось завершить скачивание релиза."))
}

async fn fetch_markdown_bounded(
    client: &reqwest::Client,
    url: &str,
    bearer_token: Option<&str>,
    provider: &str,
    accept_header: &str,
) -> Option<String> {
    if !is_allowed_release_url(url) {
        return None;
    }
    let mut req = client.get(url).header("Accept", accept_header);
    if let Some(tok) = bearer_token {
        if provider == "gitlab" {
            req = req.header("PRIVATE-TOKEN", tok);
        } else {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
    }
    let mut res = req.send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if buf.len() + chunk.len() > MAX_DOC_MARKDOWN_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(buf).ok()?.replace('\0', "");
    (!text.trim().is_empty()).then_some(text)
}

fn percent_encode_repo_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() * 2);
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn sync_repository_docs(
    state: &AppState,
    client: &reqwest::Client,
    hook_id: Uuid,
    module_id: Uuid,
    provider: &str,
    repo_slug: &str,
    docs_path: &str,
    token: Option<&str>,
) -> Result<Vec<Value>, AppError> {
    let mut fetched: Vec<(String, String)> = Vec::new();

    if provider == "github" {
        let readme_url = format!("https://api.github.com/repos/{repo_slug}/readme");
        if let Some(md) = fetch_markdown_bounded(
            client,
            &readme_url,
            token,
            "github",
            "application/vnd.github.raw+json",
        )
        .await
        {
            fetched.push(("README.md".into(), md));
        }

        let clean_dir = docs_path.trim().trim_matches('/');
        if !clean_dir.is_empty() && valid_docs_path(clean_dir) {
            let dir_url = format!("https://api.github.com/repos/{repo_slug}/contents/{clean_dir}");
            if let Ok(Value::Array(entries)) =
                fetch_json_bounded(client, &dir_url, token, "github").await
            {
                for entry in entries {
                    if fetched.len() >= MAX_SYNC_DOC_FILES {
                        break;
                    }
                    if entry["type"].as_str() != Some("file") {
                        continue;
                    }
                    let Some(path) = entry["path"].as_str() else {
                        continue;
                    };
                    let lc = path.to_ascii_lowercase();
                    if !lc.ends_with(".md") || !valid_docs_path(path) {
                        continue;
                    }
                    let file_url =
                        format!("https://api.github.com/repos/{repo_slug}/contents/{path}");
                    if let Some(md) = fetch_markdown_bounded(
                        client,
                        &file_url,
                        token,
                        "github",
                        "application/vnd.github.raw+json",
                    )
                    .await
                    {
                        fetched.push((path.to_owned(), md));
                    }
                }
            }
        }
    } else {
        let encoded_slug = repo_slug.replace('/', "%2F");
        let readme_url = format!(
            "https://gitlab.com/api/v4/projects/{encoded_slug}/repository/files/README.md/raw"
        );
        if let Some(md) =
            fetch_markdown_bounded(client, &readme_url, token, "gitlab", "text/plain").await
        {
            fetched.push(("README.md".into(), md));
        }
        let clean_dir = docs_path.trim().trim_matches('/');
        if !clean_dir.is_empty() && valid_docs_path(clean_dir) {
            let encoded_dir = percent_encode_repo_path(clean_dir);
            let tree_url = format!(
                "https://gitlab.com/api/v4/projects/{encoded_slug}/repository/tree?path={encoded_dir}&per_page=20"
            );
            if let Ok(Value::Array(entries)) =
                fetch_json_bounded(client, &tree_url, token, "gitlab").await
            {
                for entry in entries {
                    if fetched.len() >= MAX_SYNC_DOC_FILES {
                        break;
                    }
                    if entry["type"].as_str() != Some("blob") {
                        continue;
                    }
                    let Some(path) = entry["path"].as_str() else {
                        continue;
                    };
                    if !path.to_ascii_lowercase().ends_with(".md") || !valid_docs_path(path) {
                        continue;
                    }
                    let encoded_file = percent_encode_repo_path(path);
                    let raw_url = format!(
                        "https://gitlab.com/api/v4/projects/{encoded_slug}/repository/files/{encoded_file}/raw"
                    );
                    if let Some(md) =
                        fetch_markdown_bounded(client, &raw_url, token, "gitlab", "text/plain")
                            .await
                    {
                        fetched.push((path.to_owned(), md));
                    }
                }
            }
        }
    }

    let mut synced_pages = Vec::new();
    let mut tx = state.db.begin().await?;
    let valid: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM modules m JOIN module_vcs_sync v ON m.id=v.module_id AND m.seller_id=v.seller_id
         JOIN users u ON u.id=m.seller_id
         WHERE v.id=$1 AND v.enabled AND m.origin_kind<>'curated_oss' AND u.seller_status='approved' AND u.is_seller AND NOT u.is_anonymized
           AND u.seller_trust_tier <> 'suspended' FOR UPDATE OF m,v FOR SHARE OF u"
    ).bind(hook_id).fetch_optional(&mut *tx).await?;
    if valid != Some(module_id) {
        return Err(AppError::Forbidden);
    }
    for (idx, (rel_path, md)) in fetched.into_iter().enumerate() {
        let slug = doc_slug_from_path(&rel_path);
        let title = extract_markdown_title(&md, &rel_path);
        let clean_html = clean_editor_html(&docs_markup::markdown(&md));
        if clean_html.trim().is_empty() {
            continue;
        }
        let source_json = json!({
            "markdown": md,
            "source": "vcs_sync",
            "source_path": rel_path,
        });
        let changed = sqlx::query(
            "INSERT INTO module_docs_pages (module_id, slug, title, content_html, content_json, sort_order, is_published)
             VALUES ($1, $2, $3, $4, $5, $6, false)
             ON CONFLICT (module_id, slug) DO UPDATE
             SET title = EXCLUDED.title,
                 content_html = EXCLUDED.content_html,
                 content_json = (module_docs_pages.content_json - 'markdown') || EXCLUDED.content_json,
                 sort_order = EXCLUDED.sort_order,
                 updated_at = now()
             WHERE NOT module_docs_pages.is_published AND module_docs_pages.content_json->>'source'='vcs_sync'
               AND module_docs_pages.content_json->>'source_path'=EXCLUDED.content_json->>'source_path'",
        )
        .bind(module_id)
        .bind(&slug)
        .bind(&title)
        .bind(&clean_html)
        .bind(source_json)
        .bind(idx as i32)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            continue;
        }
        synced_pages.push(json!({
            "slug": slug,
            "title": title,
            "source_path": rel_path,
        }));
    }

    sqlx::query(
        "UPDATE module_vcs_sync
         SET last_docs_count = $2,
             last_docs_synced_at = now(),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(hook_id)
    .bind(synced_pages.len() as i16)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if !synced_pages.is_empty() {
        state.cache.bump_content();
    }
    Ok(synced_pages)
}

struct SyncedReleaseSummary {
    tag: String,
    filename: String,
    scan_status: String,
    quarantined: bool,
    critical_count: i32,
    warning_count: i32,
    docs_synced: Vec<Value>,
}

async fn perform_sync(state: &AppState, hook_id: Uuid) -> Result<SyncedReleaseSummary, AppError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        seller_id: Uuid,
        module_id: Uuid,
        provider: String,
        repo_slug: String,
        asset_glob: String,
        token_ciphertext: Option<Vec<u8>>,
        enabled: bool,
        sync_docs: bool,
        docs_path: String,
    }
    let row: Row = sqlx::query_as(
        "SELECT id, seller_id, module_id, provider, repo_slug, asset_glob, token_ciphertext, enabled, sync_docs, docs_path
         FROM module_vcs_sync WHERE id = $1",
    )
    .bind(hook_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    if !row.enabled {
        return Err(bad("Синхронизация для этого модуля отключена."));
    }
    let token = match &row.token_ciphertext {
        Some(ct) => Some(
            String::from_utf8(oauth_secret::open(ct, &storage_aad(row.id, "token"))?)
                .map_err(|_| AppError::Forbidden)?,
        ),
        None => None,
    };

    let client = vcs_client()?;
    let (tag_raw, notes_raw, asset_name, asset_url) = if row.provider == "github" {
        let api_url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            row.repo_slug
        );
        let meta = fetch_json_bounded(client, &api_url, token.as_deref(), "github").await?;
        let tag = meta["tag_name"]
            .as_str()
            .ok_or_else(|| bad("В последнем релизе GitHub не найден tag_name."))?
            .to_owned();
        let body = meta["body"].as_str().unwrap_or_default().to_owned();
        let assets = meta["assets"]
            .as_array()
            .ok_or_else(|| bad("В релизе GitHub нет прикреплённых файлов."))?;
        let chosen = assets
            .iter()
            .find(|a| {
                a["name"]
                    .as_str()
                    .is_some_and(|n| glob_matches(&row.asset_glob, n))
            })
            .ok_or_else(|| bad("Не найден файл релиза по заданному шаблону (*.ocmod.zip)."))?;
        let name = chosen["name"]
            .as_str()
            .unwrap_or("release.ocmod.zip")
            .to_owned();
        let url = if token.is_some() {
            chosen["url"]
                .as_str()
                .or_else(|| chosen["browser_download_url"].as_str())
        } else {
            chosen["browser_download_url"].as_str()
        }
        .ok_or_else(|| bad("У файла релиза отсутствует ссылка для скачивания."))?
        .to_owned();
        (tag, body, name, url)
    } else {
        let encoded_slug = row.repo_slug.replace('/', "%2F");
        let api_url =
            format!("https://gitlab.com/api/v4/projects/{encoded_slug}/releases/permalink/latest");
        let meta = fetch_json_bounded(client, &api_url, token.as_deref(), "gitlab").await?;
        let tag = meta["tag_name"]
            .as_str()
            .ok_or_else(|| bad("В последнем релизе GitLab не найден tag_name."))?
            .to_owned();
        let body = meta["description"].as_str().unwrap_or_default().to_owned();
        let links = meta["assets"]["links"]
            .as_array()
            .ok_or_else(|| bad("В релизе GitLab не найдены ссылки на архивы."))?;
        let chosen = links
            .iter()
            .find(|a| {
                a["name"]
                    .as_str()
                    .is_some_and(|n| glob_matches(&row.asset_glob, n))
                    || a["direct_asset_url"]
                        .as_str()
                        .and_then(|u| u.rsplit('/').next())
                        .is_some_and(|n| glob_matches(&row.asset_glob, n))
            })
            .ok_or_else(|| bad("В релизе GitLab не найден архив по шаблону (*.ocmod.zip)."))?;
        let url = chosen["direct_asset_url"]
            .as_str()
            .or_else(|| chosen["url"].as_str())
            .ok_or_else(|| bad("У ассета GitLab отсутствует HTTPS-ссылка."))?
            .to_owned();
        let name = chosen["name"]
            .as_str()
            .or_else(|| url.rsplit('/').next())
            .unwrap_or("release.ocmod.zip")
            .to_owned();
        (tag, body, name, url)
    };

    let version = sanitize_release_version(&tag_raw)
        .ok_or_else(|| bad("Некорректный формат тега релиза."))?;
    let filename = sanitize_release_filename(&asset_name, &version);
    let zip_bytes =
        download_release_zip(client, &asset_url, token.as_deref(), &row.provider).await?;
    let (zip_bytes, report) = tokio::task::spawn_blocking(move || {
        let report = release_scanner::scan_zip_bytes(&zip_bytes);
        (zip_bytes, report)
    })
    .await
    .map_err(|_| bad("Не удалось проверить архив."))?;
    let quarantined = report.critical_count > 0 || report.status == "blocked";

    let mut tx = state.db.begin().await?;
    let valid: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM modules m JOIN module_vcs_sync v ON m.id=v.module_id AND m.seller_id=v.seller_id
         JOIN users u ON u.id=m.seller_id
         WHERE v.id=$1 AND v.enabled AND m.origin_kind<>'curated_oss' AND u.seller_status='approved' AND u.is_seller AND NOT u.is_anonymized
           AND u.seller_trust_tier <> 'suspended' FOR UPDATE OF m,v FOR SHARE OF u"
    ).bind(hook_id).fetch_optional(&mut *tx).await?;
    if valid != Some(row.module_id) {
        return Err(AppError::Forbidden);
    }
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM module_releases WHERE module_id=$1 AND version=$2)",
    )
    .bind(row.module_id)
    .bind(&version)
    .fetch_one(&mut *tx)
    .await?
    {
        return Err(bad("Эта версия уже загружена. Выпустите новый тег."));
    }
    let (release_id, _) = downloads::store_archive(
        state,
        &mut tx,
        row.module_id,
        row.seller_id,
        Archive {
            version: version.clone(),
            label: format!("Git {} ({})", row.provider, tag_raw),
            filename: filename.clone(),
            bytes: zip_bytes,
        },
    )
    .await?;

    let quarantine_reason = if quarantined {
        report.primary_block_reason()
    } else {
        String::new()
    };
    sqlx::query(
        "UPDATE module_releases
         SET security_scan_status = $2,
             security_scanned_at = now(),
             release_status = CASE WHEN $3 THEN 'quarantined' ELSE release_status END,
             quarantine_reason = CASE WHEN $3 THEN $4 ELSE quarantine_reason END
         WHERE id = $1",
    )
    .bind(release_id)
    .bind(&report.status)
    .bind(quarantined)
    .bind(&quarantine_reason)
    .execute(&mut *tx)
    .await?;

    if !quarantined {
        let existing_changelog: String =
            sqlx::query_scalar("SELECT changelog_md FROM modules WHERE id = $1 FOR UPDATE")
                .bind(row.module_id)
                .fetch_one(&mut *tx)
                .await?;
        let updated_changelog = merge_changelog_entry(&existing_changelog, &version, &notes_raw);
        sqlx::query("UPDATE modules SET changelog_md = $2, updated_at = now() WHERE id = $1")
            .bind(row.module_id)
            .bind(&updated_changelog)
            .execute(&mut *tx)
            .await?;
    }
    let status_label = if quarantined {
        "quarantined_by_scanner"
    } else {
        "synced_clean"
    };
    sqlx::query(
        "UPDATE module_vcs_sync
         SET last_tag = $2, last_status = $3, last_scan_status = $4,
             last_synced_at = now(), updated_at = now()
         WHERE id = $1",
    )
    .bind(row.id)
    .bind(&tag_raw)
    .bind(status_label)
    .bind(&report.status)
    .execute(&mut *tx)
    .await?;

    let mod_meta: Option<(String, String)> = sqlx::query_as("SELECT slug, title FROM modules WHERE id = $1")
        .bind(row.module_id)
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::services::storage_hub::wake_worker();
    state.cache.bump_catalog();
    if !quarantined
        && let Some((slug, title)) = mod_meta
    {
        let st = state.clone();
        let mod_id = row.module_id;
        let seller_id = row.seller_id;
        let ver = version.clone();
        tokio::spawn(async move {
            crate::services::notifications_hub::notify_module_release(
                st, mod_id, seller_id, slug, title, release_id, ver,
            )
            .await;
        });
    }

    let docs_synced = if !quarantined && row.sync_docs {
        sync_repository_docs(
            state,
            client,
            row.id,
            row.module_id,
            &row.provider,
            &row.repo_slug,
            &row.docs_path,
            token.as_deref(),
        )
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    state.chat_hub.publish_user_live(
        row.seller_id,
        crate::services::chat_hub::UserLiveEvent::VcsSyncUpdated {
            module_id: row.module_id.to_string(),
            repo_slug: row.repo_slug.clone(),
            tag: tag_raw.clone(),
            scan_status: report.status.clone(),
            docs_synced: docs_synced.len(),
        },
    );
    Ok(SyncedReleaseSummary {
        tag: tag_raw,
        filename,
        scan_status: report.status,
        quarantined,
        critical_count: report.critical_count,
        warning_count: report.warning_count,
        docs_synced,
    })
}

pub async fn trigger_sync(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<TriggerSyncInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = seller_id(&state, &headers).await?;
    let hook_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM module_vcs_sync WHERE module_id = $1 AND seller_id = $2",
    )
    .bind(input.module_id)
    .bind(seller)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let summary = perform_sync(&state, hook_id).await?;
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "tag": summary.tag,
        "filename": summary.filename,
        "scan_status": summary.scan_status,
        "quarantined": summary.quarantined,
        "critical_count": summary.critical_count,
        "warning_count": summary.warning_count,
        "docs_synced": summary.docs_synced,
    }))))
}

pub async fn sync_docs_only(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<TriggerSyncInput>,
) -> Result<axum::response::Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller = seller_id(&state, &headers).await?;
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        module_id: Uuid,
        provider: String,
        repo_slug: String,
        docs_path: String,
        token_ciphertext: Option<Vec<u8>>,
        enabled: bool,
    }
    let row: Row = sqlx::query_as(
        "SELECT id, module_id, provider, repo_slug, docs_path, token_ciphertext, enabled
         FROM module_vcs_sync WHERE module_id = $1 AND seller_id = $2",
    )
    .bind(input.module_id)
    .bind(seller)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;
    if !row.enabled {
        return Err(bad("Синхронизация для этого модуля отключена."));
    }
    let token = match &row.token_ciphertext {
        Some(ct) => Some(
            String::from_utf8(oauth_secret::open(ct, &storage_aad(row.id, "token"))?)
                .map_err(|_| AppError::Forbidden)?,
        ),
        None => None,
    };
    let client = vcs_client()?;
    let pages = sync_repository_docs(
        &state,
        client,
        row.id,
        row.module_id,
        &row.provider,
        &row.repo_slug,
        &row.docs_path,
        token.as_deref(),
    )
    .await?;
    state.chat_hub.publish_user_live(
        seller,
        crate::services::chat_hub::UserLiveEvent::VcsSyncUpdated {
            module_id: row.module_id.to_string(),
            repo_slug: row.repo_slug,
            tag: "docs".to_owned(),
            scan_status: "clean".to_owned(),
            docs_synced: pages.len(),
        },
    );
    Ok(super::session::no_store(Json(json!({
        "ok": true,
        "docs_count": pages.len(),
        "docs_synced": pages,
    }))))
}

pub async fn webhook(
    State(state): State<AppState>,
    Path((provider, hook_id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let provider = provider.to_ascii_lowercase();
    if !valid_provider(&provider) {
        return Err(AppError::NotFound);
    }
    let secret_ct: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT webhook_secret_ciphertext
         FROM module_vcs_sync
         WHERE id = $1 AND provider = $2 AND enabled = true",
    )
    .bind(hook_id)
    .bind(&provider)
    .fetch_optional(&state.db)
    .await?;
    let Some(secret_ct) = secret_ct else {
        return Err(AppError::Unauthorized);
    };
    let secret = String::from_utf8(oauth_secret::open(
        &secret_ct,
        &storage_aad(hook_id, "webhook"),
    )?)
    .map_err(|_| AppError::Unauthorized)?;

    let verified = if provider == "github" {
        headers
            .get("x-hub-signature-256")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|sig| verify_github_signature(&secret, sig, &body))
    } else {
        headers
            .get("x-gitlab-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|tok| verify_gitlab_token(&secret, tok))
    };
    if !verified {
        return Err(AppError::Unauthorized);
    }

    if provider == "github" {
        let event = headers
            .get("x-github-event")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if event == "ping" {
            return Ok((StatusCode::OK, Json(json!({ "ok": true, "event": "ping" }))));
        }
        if event != "release" {
            return Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "ok": true, "ignored": event })),
            ));
        }
        let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if payload["action"].as_str() != Some("published") {
            return Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "ok": true, "ignored": "action" })),
            ));
        }
    }

    let summary = perform_sync(&state, hook_id).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "tag": summary.tag,
            "scan_status": summary.scan_status,
            "quarantined": summary.quarantined,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_repos_globs_and_release_host_allowlist() {
        assert!(valid_repo_slug("github", "strizh-dev/oc-yookassa"));
        assert!(!valid_repo_slug("github", "a/b/c"));
        assert!(valid_repo_slug("gitlab", "agency/opencart/cdek-pvz"));
        assert!(!valid_repo_slug("gitlab", "agency/../secret"));

        assert!(valid_asset_glob("*.ocmod.zip"));
        assert!(valid_asset_glob("strizh-*.zip"));
        assert!(!valid_asset_glob("*.php"));
        assert!(!valid_asset_glob("../evil.zip"));

        assert!(glob_matches("*.ocmod.zip", "yookassa-54fz-v3.2.ocmod.zip"));
        assert!(!glob_matches("*.ocmod.zip", "source.tar.gz"));

        assert!(is_allowed_release_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123.zip"
        ));
        assert!(is_allowed_release_url(
            "https://gitlab.com/agency/mod/-/releases/v1.0/downloads/mod.ocmod.zip"
        ));
        assert!(!is_allowed_release_url("http://github.com/a/b/mod.zip"));
        assert!(!is_allowed_release_url("https://127.0.0.1/mod.zip"));
        assert!(!is_allowed_release_url(
            "https://github.com.evil.org/mod.zip"
        ));
    }

    #[test]
    fn verifies_github_hmac_and_gitlab_token_constant_time() {
        let key = uuid::Uuid::now_v7().to_string();
        let secret = key.as_str();
        let body = br#"{"action":"published","release":{"tag_name":"v2.1.0"}}"#;
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let hex: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let header = format!("sha256={hex}");
        assert!(verify_github_signature(secret, &header, body));
        assert!(!verify_github_signature("wrong-secret", &header, body));
        assert!(!verify_github_signature(secret, "sha256=deadbeef", body));

        assert!(verify_gitlab_token(secret, secret));
        assert!(!verify_gitlab_token(secret, "other"));
    }

    #[test]
    fn merges_changelog_idempotently() {
        let first = merge_changelog_entry("", "3.1.0", "- Добавлен PHP 8.3");
        assert!(first.contains("## v3.1.0"));
        let again = merge_changelog_entry(&first, "3.1.0", "- Другой текст");
        assert_eq!(first, again);
        let second = merge_changelog_entry(&first, "3.2.0", "- Поддержка ocStore 3.0.3.9");
        assert!(second.starts_with("## v3.2.0"));
        assert!(second.contains("## v3.1.0"));
    }

    #[test]
    fn validates_docs_path_and_derives_safe_slugs_and_titles() {
        assert!(valid_docs_path("docs"));
        assert!(valid_docs_path("docs/ru"));
        assert!(valid_docs_path(""));
        assert!(!valid_docs_path("../secrets"));
        assert!(!valid_docs_path("docs/../../etc/passwd"));
        assert!(!valid_docs_path("a/b/c/d"));

        assert_eq!(doc_slug_from_path("README.md"), "install-and-setup");
        assert_eq!(
            doc_slug_from_path("docs/01-webhooks.md"),
            "docs-01-webhooks"
        );
        assert_eq!(
            extract_markdown_title("# Установка СДЭК 2.0\nТекст", "README.md"),
            "Установка СДЭК 2.0"
        );
        assert_eq!(
            extract_markdown_title("Без заголовка", "README.md"),
            "Инструкция по установке и настройке"
        );
    }
}
