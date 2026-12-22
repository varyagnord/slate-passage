use crate::{
    error::AppError,
    services::{chat_hub::VideoGatewayEvent, oauth_secret, video_embed::parse_video_embed},
    state::AppState,
};
use bytes::Bytes;
use futures_util::stream;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::io::AsyncReadExt;
use url::Url;
use uuid::Uuid;

static SHARED_GATEWAY_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

pub const VK_API: &str = "https://api.vk.ru/method";
pub const VK_API_VERSION: &str = "5.199";
pub const RUTUBE_API: &str = "https://rutube.ru/api";

pub fn valid_provider(provider: &str) -> bool {
    matches!(provider, "vk_video" | "rutube")
}

pub fn valid_purpose(purpose: &str) -> bool {
    matches!(
        purpose,
        "module_review" | "module_guide" | "exchange_demo" | "news"
    )
}

pub fn seal_pool_token(provider: &str, token: &str) -> anyhow::Result<Vec<u8>> {
    oauth_secret::seal(token.as_bytes(), &format!("video-pool/{provider}"))
}

pub fn open_pool_token(provider: &str, cipher: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(oauth_secret::open(
        cipher,
        &format!("video-pool/{provider}"),
    )?)?)
}

pub fn seal_author_token(provider: &str, user_id: Uuid, token: &str) -> anyhow::Result<Vec<u8>> {
    oauth_secret::seal(
        token.as_bytes(),
        &format!("video-author/{provider}/{user_id}"),
    )
}

pub fn open_author_token(provider: &str, user_id: Uuid, cipher: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(oauth_secret::open(
        cipher,
        &format!("video-author/{provider}/{user_id}"),
    )?)?)
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct VideoGatewaySettings {
    pub enabled: bool,
    pub require_verified_author: bool,
    pub require_premoderation: bool,
    pub prefer_author_oauth: bool,
    pub default_provider: String,
    pub max_file_mb: i32,
    pub max_duration_secs: i32,
    pub daily_quota_per_user: i32,
    pub quarantine_default_title: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct CachedPoolSummary {
    pub id: Uuid,
    pub provider: String,
    pub label: String,
    pub owner_id: i64,
    pub max_videos: i32,
    pub current_videos: i32,
    pub quarantine_album_id: String,
    pub priority: i32,
}

#[derive(Clone, Debug)]
pub struct VideoGatewayGraphSnapshot {
    pub settings: VideoGatewaySettings,
    pub pools: Vec<CachedPoolSummary>,
}

pub async fn load_settings(state: &AppState) -> Result<VideoGatewaySettings, AppError> {
    let row = sqlx::query_as::<_, VideoGatewaySettings>(
        "SELECT enabled, require_verified_author, require_premoderation, prefer_author_oauth,
                default_provider, max_file_mb, max_duration_secs, daily_quota_per_user,
                quarantine_default_title
         FROM video_gateway_settings
         WHERE singleton = true",
    )
    .fetch_optional(&state.db)
    .await?;
    Ok(row.unwrap_or(VideoGatewaySettings {
        enabled: false,
        require_verified_author: true,
        require_premoderation: true,
        prefer_author_oauth: true,
        default_provider: "vk_video".into(),
        max_file_mb: 250,
        max_duration_secs: 600,
        daily_quota_per_user: 5,
        quarantine_default_title: "Карантин (на премодерации)".into(),
    }))
}

pub async fn load_graph_cached(state: &AppState) -> Result<Arc<VideoGatewayGraphSnapshot>, AppError> {
    let epoch = state.cache.video_gateway_epoch();
    let key = format!("video_gateway:graph:{epoch}");
    state
        .cache
        .get_or_load(
            key,
            |snap: &VideoGatewayGraphSnapshot| 512 + (snap.pools.len() as u32) * 192,
            || async {
                let settings = load_settings(state).await?;
                let pools = sqlx::query_as::<_, CachedPoolSummary>(
                    "SELECT id, provider, label, owner_id, max_videos, current_videos,
                            quarantine_album_id, priority
                     FROM video_hosting_pools
                     WHERE enabled AND token_ciphertext IS NOT NULL AND current_videos < max_videos
                     ORDER BY priority ASC, current_videos ASC, id ASC",
                )
                .fetch_all(&state.db)
                .await?;
                Ok(VideoGatewayGraphSnapshot { settings, pools })
            },
        )
        .await
}

pub fn temp_root(state: &AppState) -> PathBuf {
    state.config.release_dir.join("video-gateway-tmp")
}

/// Строгая проверка расширения и магических байтов видеоконтейнера (MP4/MOV `ftyp` или WebM/EBML).
pub fn detect_video_container(filename: &str, head: &[u8]) -> Option<&'static str> {
    let lower = filename.to_ascii_lowercase();
    let ext = if lower.ends_with(".mp4") {
        "mp4"
    } else if lower.ends_with(".mov") {
        "mov"
    } else if lower.ends_with(".webm") {
        "webm"
    } else {
        return None;
    };
    if head.len() < 12 {
        return None;
    }
    match ext {
        "mp4" | "mov" => {
            if &head[4..8] == b"ftyp" {
                Some(ext)
            } else {
                None
            }
        }
        "webm" => {
            if head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
                Some("webm")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Защита от SSRF при загрузке видео по URL, который вернул внешний API.
pub fn validate_upload_target(provider: &str, raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "Некорректный URL загрузки от провайдера".to_owned())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err("Провайдер вернул небезопасный URL загрузки".into());
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = match provider {
        "vk_video" => [
            "vk.com",
            "vk.ru",
            "vkvideo.ru",
            "userapi.com",
            "mycdn.me",
            "okcdn.ru",
        ]
        .as_slice(),
        "rutube" => ["rutube.ru", "rtbcdn.ru", "rutubelist.ru"].as_slice(),
        _ => &[],
    };
    let ok = allowed
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|prefix| prefix.ends_with('.')));
    if !ok {
        return Err(format!("Хост загрузки ({host}) не входит в белый список {provider}"));
    }
    Ok(url)
}

fn file_body_stream(file: tokio::fs::File) -> reqwest::Body {
    let stream = stream::unfold(file, |mut f| async move {
        let mut buf = vec![0_u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), f))
            }
            Err(e) => Some((Err(e), f)),
        }
    });
    reqwest::Body::wrap_stream(stream)
}

/// Санитизирует имя загружаемого файла для безопасной передачи в multipart-заголовок провайдера.
pub fn sanitize_upload_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("video.mp4")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\'' | ';' | '\0'))
        .take(96)
        .collect();
    if cleaned.is_empty() {
        "video.mp4".to_owned()
    } else {
        cleaned
    }
}

fn build_gateway_http() -> anyhow::Result<reqwest::Client> {
    if let Some(existing) = SHARED_GATEWAY_HTTP.get() {
        return Ok(existing.clone());
    }
    let built = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .pool_idle_timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .build()?;
    let _ = SHARED_GATEWAY_HTTP.set(built.clone());
    Ok(built)
}

pub async fn remove_temp_file(path: &str) {
    if !path.is_empty() {
        let _ = tokio::fs::remove_file(Path::new(path)).await;
    }
}

fn emit_job_progress(
    state: &AppState,
    job_id: Uuid,
    uploader_id: Uuid,
    module_id: Option<Uuid>,
    provider: &str,
    ownership_mode: &str,
    status: &str,
    progress_pct: i16,
    embed_url: &str,
    public_url: &str,
    last_error: &str,
) {
    let evt = VideoGatewayEvent::JobProgress {
        job_id: job_id.to_string(),
        uploader_id: uploader_id.to_string(),
        module_id: module_id.map(|id| id.to_string()).unwrap_or_default(),
        provider: provider.to_owned(),
        ownership_mode: ownership_mode.to_owned(),
        status: status.to_owned(),
        progress_pct,
        embed_url: embed_url.to_owned(),
        public_url: public_url.to_owned(),
        last_error: last_error.to_owned(),
    };
    state.chat_hub.publish_video_user(uploader_id, evt.clone());
    state.chat_hub.publish_video_admin(evt);
}

async fn emit_moderation_count(state: &AppState) {
    if let Ok(cnt) = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM video_upload_jobs WHERE status = 'awaiting_moderation'",
    )
    .fetch_one(&state.db)
    .await
    {
        state
            .chat_hub
            .publish_video_admin(VideoGatewayEvent::ModerationQueueChanged { pending_count: cnt });
    }
}

async fn vk_call(
    client: &reqwest::Client,
    method: &str,
    token: &str,
    params: &[(&str, String)],
) -> Result<Value, String> {
    let mut form_params: Vec<(&str, &str)> = Vec::with_capacity(params.len() + 2);
    for (k, v) in params {
        form_params.push((*k, v.as_str()));
    }
    form_params.push(("access_token", token));
    form_params.push(("v", VK_API_VERSION));

    let resp = client
        .post(format!("{VK_API}/{method}"))
        .form(&form_params)
        .send()
        .await
        .map_err(|e| format!("Сбой сети VK API ({method}): {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Некорректный JSON VK API ({method}, {status}): {e}"))?;
    if let Some(err) = val.get("error") {
        let code = err["error_code"].as_i64().unwrap_or(0);
        let msg = err["error_msg"].as_str().unwrap_or("VK API error");
        return Err(format!("VK API error {code}: {msg}"));
    }
    Ok(val["response"].clone())
}

async fn process_vk_upload(
    state: &AppState,
    client: &reqwest::Client,
    token: &str,
    group_owner_id: i64,
    quarantine_album_id: &str,
    target_playlist_id: &str,
    premoderation: bool,
    job_id: Uuid,
    uploader_id: Uuid,
    module_id: Option<Uuid>,
    ownership_mode: &str,
    title: &str,
    description: &str,
    temp_path: &str,
    original_filename: &str,
) -> Result<(String, String, String, String, String, bool), String> {
    let mut save_params = vec![
        ("name", title.to_owned()),
        ("description", description.to_owned()),
        ("wallpost", "0".to_owned()),
    ];
    if group_owner_id < 0 {
        save_params.push(("group_id", group_owner_id.abs().to_string()));
    }
    if premoderation && ownership_mode == "platform_pool" {
        save_params.push(("privacy_view", "nobody".to_owned()));
        save_params.push(("privacy_comment", "nobody".to_owned()));
        if !quarantine_album_id.trim().is_empty() {
            save_params.push(("album_id", quarantine_album_id.trim().to_owned()));
        }
    } else if !target_playlist_id.trim().is_empty() {
        save_params.push(("album_id", target_playlist_id.trim().to_owned()));
    }

    let saved = vk_call(client, "video.save", token, &save_params).await?;
    let upload_url_raw = saved["upload_url"]
        .as_str()
        .ok_or_else(|| "VK video.save не вернул upload_url".to_owned())?;
    let upload_url = validate_upload_target("vk_video", upload_url_raw)?;
    let owner_id = saved["owner_id"]
        .as_i64()
        .ok_or_else(|| "VK video.save не вернул owner_id".to_owned())?;
    let video_id = saved["video_id"]
        .as_i64()
        .ok_or_else(|| "VK video.save не вернул video_id".to_owned())?;

    emit_job_progress(
        state,
        job_id,
        uploader_id,
        module_id,
        "vk_video",
        ownership_mode,
        "uploading",
        40,
        "",
        "",
        "",
    );

    let file = tokio::fs::File::open(temp_path)
        .await
        .map_err(|e| format!("Не удалось открыть буфер видео: {e}"))?;
    let file_len = file
        .metadata()
        .await
        .map_err(|e| format!("Ошибка чтения размера видео: {e}"))?
        .len();
    let body = file_body_stream(file);
    let safe_name = sanitize_upload_filename(original_filename);
    let part = reqwest::multipart::Part::stream_with_length(body, file_len).file_name(safe_name);
    let form = reqwest::multipart::Form::new().part("video_file", part);

    let up_resp = client
        .post(upload_url)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Ошибка потоковой передачи файла в VK: {e}"))?;
    if !up_resp.status().is_success() {
        let st = up_resp.status();
        let txt = up_resp.text().await.unwrap_or_default();
        return Err(format!("VK upload server HTTP {st}: {txt}"));
    }

    let _ = sqlx::query(
        "UPDATE video_upload_jobs
         SET status = 'processing', progress_pct = 75,
             external_owner_id = $2, external_video_id = $3, updated_at = now()
         WHERE id = $1",
    )
    .bind(job_id)
    .bind(owner_id.to_string())
    .bind(video_id.to_string())
    .execute(&state.db)
    .await;

    emit_job_progress(
        state,
        job_id,
        uploader_id,
        module_id,
        "vk_video",
        ownership_mode,
        "processing",
        75,
        "",
        "",
        "",
    );

    // Опрос готовности транскодинга на стороне VK (короткий цикл, при задержке завершится в следующем тике или сразу отдаст канонический URL)
    let pair = format!("{owner_id}_{video_id}");
    let mut poster_url = String::new();
    let mut ready = false;
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Ok(info) = vk_call(
            client,
            "video.get",
            token,
            &[("videos", pair.clone())],
        )
        .await
            && let Some(item) = info["items"].as_array().and_then(|arr| arr.first())
        {
            if let Some(img) = item["image"]
                .as_array()
                .and_then(|imgs| imgs.last())
                .and_then(|i| i["url"].as_str())
            {
                poster_url = img.to_owned();
            }
            if item["processing"].as_i64().unwrap_or(0) == 0 {
                ready = true;
                break;
            }
        }
    }

    let canonical_public = format!("https://vkvideo.ru/video{owner_id}_{video_id}");
    let embed = parse_video_embed(&canonical_public)
        .map(|v| v.embed_url)
        .unwrap_or_else(|| format!("https://vk.com/video_ext.php?oid={owner_id}&id={video_id}&hd=2"));

    Ok((
        owner_id.to_string(),
        video_id.to_string(),
        embed,
        canonical_public,
        poster_url,
        ready,
    ))
}

async fn process_rutube_upload(
    state: &AppState,
    client: &reqwest::Client,
    token: &str,
    premoderation: bool,
    job_id: Uuid,
    uploader_id: Uuid,
    module_id: Option<Uuid>,
    ownership_mode: &str,
    title: &str,
    description: &str,
    temp_path: &str,
    original_filename: &str,
) -> Result<(String, String, String, String, String, bool), String> {
    let init_resp = client
        .post(format!("{RUTUBE_API}/video/"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "title": title,
            "description": description,
            "is_hidden": premoderation && ownership_mode == "platform_pool",
        }))
        .send()
        .await
        .map_err(|e| format!("Сбой сети Rutube API: {e}"))?;
    let init_status = init_resp.status();
    let init_text = init_resp.text().await.unwrap_or_default();
    if !init_status.is_success() {
        return Err(format!("Rutube API ({init_status}): {init_text}"));
    }
    let init_val: Value = serde_json::from_str(&init_text)
        .map_err(|_| "Некорректный JSON ответа Rutube API".to_owned())?;
    let video_id = init_val["id"]
        .as_str()
        .or_else(|| init_val["video_id"].as_str())
        .ok_or_else(|| "Rutube API не вернул ID видео".to_owned())?
        .to_owned();
    let upload_url_raw = init_val["upload_url"]
        .as_str()
        .ok_or_else(|| "Rutube API не вернул upload_url (требуется партнёрский доступ)".to_owned())?;
    let upload_url = validate_upload_target("rutube", upload_url_raw)?;

    emit_job_progress(
        state,
        job_id,
        uploader_id,
        module_id,
        "rutube",
        ownership_mode,
        "uploading",
        40,
        "",
        "",
        "",
    );

    let file = tokio::fs::File::open(temp_path)
        .await
        .map_err(|e| format!("Не удалось открыть буфер видео: {e}"))?;
    let file_len = file
        .metadata()
        .await
        .map_err(|e| format!("Ошибка чтения размера видео: {e}"))?
        .len();
    let body = file_body_stream(file);
    let safe_name = sanitize_upload_filename(original_filename);
    let part = reqwest::multipart::Part::stream_with_length(body, file_len).file_name(safe_name);
    let form = reqwest::multipart::Form::new().part("video", part);

    let up_resp = client
        .post(upload_url)
        .bearer_auth(token)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("Ошибка передачи файла на Rutube: {e}"))?;
    if !up_resp.status().is_success() {
        let st = up_resp.status();
        let txt = up_resp.text().await.unwrap_or_default();
        return Err(format!("Rutube upload server HTTP {st}: {txt}"));
    }

    let canonical_public = format!("https://rutube.ru/video/{video_id}/");
    let embed = format!("https://rutube.ru/play/embed/{video_id}");
    Ok((
        "0".into(),
        video_id,
        embed,
        canonical_public,
        String::new(),
        true,
    ))
}

async fn process_one_job(state: &AppState) -> anyhow::Result<bool> {
    #[derive(sqlx::FromRow)]
    struct ClaimedJob {
        id: Uuid,
        uploader_id: Uuid,
        module_id: Option<Uuid>,
        ownership_mode: String,
        provider: String,
        pool_id: Option<Uuid>,
        playlist_id: String,
        title: String,
        description: String,
        original_filename: String,
        temp_file_path: String,
    }

    // Восстанавливаем «зависшие» задачи в status='uploading' (> 15 мин) после рестарта воркера
    #[derive(sqlx::FromRow)]
    struct StuckJob {
        id: Uuid,
        pool_id: Option<Uuid>,
        temp_file_path: String,
        attempts: i32,
    }
    if let Ok(stuck_rows) = sqlx::query_as::<_, StuckJob>(
        "SELECT id, pool_id, temp_file_path, attempts
         FROM video_upload_jobs
         WHERE status = 'uploading' AND updated_at < now() - interval '15 minutes'
         LIMIT 5",
    )
    .fetch_all(&state.db)
    .await
    {
        for stuck in stuck_rows {
            let file_ok = !stuck.temp_file_path.is_empty()
                && tokio::fs::metadata(&stuck.temp_file_path).await.is_ok();
            if file_ok && stuck.attempts < 3 {
                let _ = sqlx::query(
                    "UPDATE video_upload_jobs
                     SET status = 'queued', progress_pct = 5, next_run_at = now(),
                         last_error = 'Повтор после перезапуска воркера', updated_at = now()
                     WHERE id = $1 AND status = 'uploading'",
                )
                .bind(stuck.id)
                .execute(&state.db)
                .await;
            } else {
                remove_temp_file(&stuck.temp_file_path).await;
                let res = sqlx::query(
                    "UPDATE video_upload_jobs
                     SET status = 'failed', progress_pct = 0, temp_file_path = '',
                         last_error = 'Таймаут загрузки видео (временный файл очищен)', updated_at = now()
                     WHERE id = $1 AND status = 'uploading'",
                )
                .bind(stuck.id)
                .execute(&state.db)
                .await;
                if res.as_ref().is_ok_and(|r| r.rows_affected() > 0)
                    && let Some(pid) = stuck.pool_id
                {
                    let _ = sqlx::query(
                        "UPDATE video_hosting_pools
                         SET current_videos = greatest(0, current_videos - 1), updated_at = now()
                         WHERE id = $1",
                    )
                    .bind(pid)
                    .execute(&state.db)
                    .await;
                }
            }
        }
    }

    let mut tx: Transaction<'_, Postgres> = state.db.begin().await?;
    let claimed: Option<ClaimedJob> = sqlx::query_as(
        "WITH picked AS (
            SELECT id
            FROM video_upload_jobs
            WHERE status = 'queued' AND next_run_at <= now()
            ORDER BY next_run_at ASC, id ASC
            LIMIT 1
            FOR UPDATE SKIP LOCKED
        )
        UPDATE video_upload_jobs j
        SET status = 'uploading', progress_pct = 15, attempts = j.attempts + 1, updated_at = now()
        FROM picked
        WHERE j.id = picked.id
        RETURNING j.id, j.uploader_id, j.module_id, j.ownership_mode, j.provider, j.pool_id,
                  j.playlist_id, j.title, j.description, j.original_filename, j.temp_file_path",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;

    let Some(job) = claimed else {
        return Ok(false);
    };

    emit_job_progress(
        state,
        job.id,
        job.uploader_id,
        job.module_id,
        &job.provider,
        &job.ownership_mode,
        "uploading",
        15,
        "",
        "",
        "",
    );

    let settings = load_settings(state).await?;
    let client = build_gateway_http()?;

    let mut group_owner_id = 0_i64;
    let mut quarantine_album_id = String::new();
    let token_res: Result<String, String> = if job.ownership_mode == "author_oauth" {
        let row: Option<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT external_owner_id, access_token_ciphertext
             FROM video_author_connections
             WHERE user_id = $1 AND provider = $2
               AND (expires_at IS NULL OR expires_at > now())",
        )
        .bind(job.uploader_id)
        .bind(&job.provider)
        .fetch_optional(&state.db)
        .await?;
        match row {
            Some((owner_ext, cipher)) => {
                group_owner_id = owner_ext.parse::<i64>().unwrap_or(0);
                open_author_token(&job.provider, job.uploader_id, &cipher)
                    .map_err(|e| format!("Ошибка расшифровки авторского токена: {e}"))
            }
            None => Err("Подключение канала автора истекло или отключено".into()),
        }
    } else if let Some(pool_id) = job.pool_id {
        let pool: Option<(i64, Option<Vec<u8>>, String)> = sqlx::query_as(
            "SELECT owner_id, token_ciphertext, quarantine_album_id
             FROM video_hosting_pools
             WHERE id = $1 AND enabled",
        )
        .bind(pool_id)
        .fetch_optional(&state.db)
        .await?;
        match pool {
            Some((oid, Some(cipher), q_album)) => {
                group_owner_id = oid;
                quarantine_album_id = q_album;
                open_pool_token(&job.provider, &cipher)
                    .map_err(|e| format!("Ошибка расшифровки токена пула: {e}"))
            }
            _ => Err("Выбранный пул видеохостинга недоступен или не содержит токен".into()),
        }
    } else {
        Err("Не выбран пул или OAuth-канал для загрузки".into())
    };

    let outcome = match token_res {
        Ok(token) => match job.provider.as_str() {
            "vk_video" => {
                process_vk_upload(
                    state,
                    &client,
                    &token,
                    group_owner_id,
                    &quarantine_album_id,
                    &job.playlist_id,
                    settings.require_premoderation,
                    job.id,
                    job.uploader_id,
                    job.module_id,
                    &job.ownership_mode,
                    &job.title,
                    &job.description,
                    &job.temp_file_path,
                    &job.original_filename,
                )
                .await
            }
            "rutube" => {
                process_rutube_upload(
                    state,
                    &client,
                    &token,
                    settings.require_premoderation,
                    job.id,
                    job.uploader_id,
                    job.module_id,
                    &job.ownership_mode,
                    &job.title,
                    &job.description,
                    &job.temp_file_path,
                    &job.original_filename,
                )
                .await
            }
            _ => Err("Неподдерживаемый видеопровайдер".into()),
        },
        Err(e) => Err(e),
    };

    remove_temp_file(&job.temp_file_path).await;

    match outcome {
        Ok((ext_owner, ext_vid, embed_url, public_url, poster_url, _ready)) => {
            let final_status =
                if job.ownership_mode == "platform_pool" && settings.require_premoderation {
                    "awaiting_moderation"
                } else {
                    "approved"
                };

            sqlx::query(
                "UPDATE video_upload_jobs
                 SET status = $2, progress_pct = 100,
                     external_owner_id = $3, external_video_id = $4,
                     embed_url = $5, public_url = $6, poster_url = $7,
                     temp_file_path = '', last_error = '', updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.id)
            .bind(final_status)
            .bind(&ext_owner)
            .bind(&ext_vid)
            .bind(&embed_url)
            .bind(&public_url)
            .bind(&poster_url)
            .execute(&state.db)
            .await?;

            if final_status == "approved" {
                let _ = sqlx::query(
                    "INSERT INTO module_video_metadata (source_url, embed_url, title, thumbnail, refresh_at)
                     VALUES ($1, $2, $3, $4, now() + interval '1 day')
                     ON CONFLICT (source_url) DO UPDATE SET
                        embed_url = excluded.embed_url,
                        title = coalesce(nullif(excluded.title, ''), module_video_metadata.title),
                        thumbnail = coalesce(nullif(excluded.thumbnail, ''), module_video_metadata.thumbnail)",
                )
                .bind(&public_url)
                .bind(&embed_url)
                .bind(&job.title)
                .bind(&poster_url)
                .execute(&state.db)
                .await;
            }

            emit_job_progress(
                state,
                job.id,
                job.uploader_id,
                job.module_id,
                &job.provider,
                &job.ownership_mode,
                final_status,
                100,
                &embed_url,
                &public_url,
                "",
            );
            emit_moderation_count(state).await;
            state.cache.bump_video_gateway();
        }
        Err(err_msg) => {
            sqlx::query(
                "UPDATE video_upload_jobs
                 SET status = 'failed', progress_pct = 0,
                     temp_file_path = '', last_error = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.id)
            .bind(&err_msg)
            .execute(&state.db)
            .await?;

            if let Some(pool_id) = job.pool_id {
                let _ = sqlx::query(
                    "UPDATE video_hosting_pools
                     SET current_videos = greatest(0, current_videos - 1),
                         last_error = $2, updated_at = now()
                     WHERE id = $1",
                )
                .bind(pool_id)
                .bind(&err_msg)
                .execute(&state.db)
                .await;
            }

            emit_job_progress(
                state,
                job.id,
                job.uploader_id,
                job.module_id,
                &job.provider,
                &job.ownership_mode,
                "failed",
                0,
                "",
                "",
                &err_msg,
            );
            state.cache.bump_video_gateway();
        }
    }

    Ok(true)
}

/// Администратор одобряет ролик из карантина: открывает видимость и прикрепляет к целевому плейлисту графа.
pub async fn approve_job(
    state: &AppState,
    job_id: Uuid,
    admin_id: Uuid,
    note: &str,
) -> Result<(), AppError> {
    #[derive(sqlx::FromRow)]
    struct JobMeta {
        uploader_id: Uuid,
        module_id: Option<Uuid>,
        provider: String,
        ownership_mode: String,
        pool_id: Option<Uuid>,
        playlist_id: String,
        external_owner_id: String,
        external_video_id: String,
        embed_url: String,
        public_url: String,
        title: String,
        poster_url: String,
    }

    let job: Option<JobMeta> = sqlx::query_as(
        "SELECT uploader_id, module_id, provider, ownership_mode, pool_id, playlist_id,
                external_owner_id, external_video_id, embed_url, public_url, title, poster_url
         FROM video_upload_jobs
         WHERE id = $1 AND status = 'awaiting_moderation'",
    )
    .bind(job_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(job) = job else {
        return Err(AppError::NotFound);
    };

    if job.ownership_mode == "platform_pool"
        && let Some(pool_id) = job.pool_id
        && !job.external_video_id.is_empty()
    {
        let cipher: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT token_ciphertext FROM video_hosting_pools WHERE id = $1",
        )
        .bind(pool_id)
        .fetch_optional(&state.db)
        .await?
        .flatten();
        let Some(cipher) = cipher else {
            return Err(AppError::BadRequest(
                "У пула видеохостинга отсутствует токен доступа для снятия видео с карантина.".into(),
            ));
        };
        let token = open_pool_token(&job.provider, &cipher)
            .map_err(|e| AppError::BadRequest(format!("Не удалось расшифровать токен пула: {e}")))?;
        let client = build_gateway_http()?;

        if job.provider == "vk_video" {
            vk_call(
                &client,
                "video.edit",
                &token,
                &[
                    ("owner_id", job.external_owner_id.clone()),
                    ("video_id", job.external_video_id.clone()),
                    ("privacy_view", "all".into()),
                    ("privacy_comment", "all".into()),
                ],
            )
            .await
            .map_err(|e| AppError::BadRequest(format!("VK Видео не открыло ролик из карантина: {e}")))?;
            if !job.playlist_id.trim().is_empty() {
                if let Err(err) = vk_call(
                    &client,
                    "video.addToAlbum",
                    &token,
                    &[
                        ("target_id", job.external_owner_id.clone()),
                        ("album_id", job.playlist_id.trim().to_owned()),
                        ("owner_id", job.external_owner_id.clone()),
                        ("video_id", job.external_video_id.clone()),
                    ],
                )
                .await
                {
                    tracing::warn!(%err, %job_id, "VK video.addToAlbum warning after approve");
                }
            }
        } else if job.provider == "rutube" {
            let resp = client
                .patch(format!("{RUTUBE_API}/video/{}/", job.external_video_id))
                .bearer_auth(&token)
                .json(&serde_json::json!({"is_hidden": false}))
                .send()
                .await
                .map_err(|e| AppError::BadRequest(format!("Сбой сети Rutube API при публикации: {e}")))?;
            if !resp.status().is_success() {
                let st = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(AppError::BadRequest(format!(
                    "Rutube API ({st}) не снял ролик с карантина: {txt}"
                )));
            }
        }
    }

    let updated = sqlx::query(
        "UPDATE video_upload_jobs
         SET status = 'approved', moderation_note = $2, moderated_by = $3,
             moderated_at = now(), updated_at = now()
         WHERE id = $1 AND status = 'awaiting_moderation'",
    )
    .bind(job_id)
    .bind(note.trim())
    .bind(admin_id)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }

    if !job.public_url.is_empty() {
        let _ = sqlx::query(
            "INSERT INTO module_video_metadata (source_url, embed_url, title, thumbnail, refresh_at)
             VALUES ($1, $2, $3, $4, now() + interval '1 day')
             ON CONFLICT (source_url) DO UPDATE SET
                embed_url = excluded.embed_url,
                title = coalesce(nullif(excluded.title, ''), module_video_metadata.title),
                thumbnail = coalesce(nullif(excluded.thumbnail, ''), module_video_metadata.thumbnail)",
        )
        .bind(&job.public_url)
        .bind(&job.embed_url)
        .bind(&job.title)
        .bind(&job.poster_url)
        .execute(&state.db)
        .await;
    }

    emit_job_progress(
        state,
        job_id,
        job.uploader_id,
        job.module_id,
        &job.provider,
        &job.ownership_mode,
        "approved",
        100,
        &job.embed_url,
        &job.public_url,
        "",
    );
    emit_moderation_count(state).await;
    state.cache.bump_video_gateway();
    Ok(())
}

/// Администратор отклоняет видео: удаляет черновик на хостинге и освобождает слот пула через RETURNING.
pub async fn reject_job(
    state: &AppState,
    job_id: Uuid,
    admin_id: Uuid,
    note: &str,
) -> Result<(), AppError> {
    #[derive(sqlx::FromRow)]
    struct JobReject {
        uploader_id: Uuid,
        module_id: Option<Uuid>,
        provider: String,
        ownership_mode: String,
        pool_id: Option<Uuid>,
        external_owner_id: String,
        external_video_id: String,
    }

    let mut tx = state.db.begin().await?;
    let rejected: Option<JobReject> = sqlx::query_as(
        "UPDATE video_upload_jobs
         SET status = 'rejected', moderation_note = $2, moderated_by = $3,
             moderated_at = now(), updated_at = now()
         WHERE id = $1 AND status IN ('awaiting_moderation', 'approved')
         RETURNING uploader_id, module_id, provider, ownership_mode, pool_id,
                   external_owner_id, external_video_id",
    )
    .bind(job_id)
    .bind(note.trim())
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(job) = rejected else {
        return Err(AppError::NotFound);
    };

    if let Some(pool_id) = job.pool_id {
        sqlx::query(
            "UPDATE video_hosting_pools
             SET current_videos = greatest(0, current_videos - 1), updated_at = now()
             WHERE id = $1",
        )
        .bind(pool_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    if job.ownership_mode == "platform_pool"
        && let Some(pool_id) = job.pool_id
        && let Ok(Some(Some(cipher))) = sqlx::query_scalar::<_, Option<Vec<u8>>>(
            "SELECT token_ciphertext FROM video_hosting_pools WHERE id = $1",
        )
        .bind(pool_id)
        .fetch_optional(&state.db)
        .await
        && let Ok(token) = open_pool_token(&job.provider, &cipher)
        && let Ok(client) = build_gateway_http()
    {
        if job.provider == "vk_video" && !job.external_video_id.is_empty() {
            let _ = vk_call(
                &client,
                "video.delete",
                &token,
                &[
                    ("owner_id", job.external_owner_id.clone()),
                    ("video_id", job.external_video_id.clone()),
                ],
            )
            .await;
        } else if job.provider == "rutube" && !job.external_video_id.is_empty() {
            let _ = client
                .delete(format!("{RUTUBE_API}/video/{}/", job.external_video_id))
                .bearer_auth(&token)
                .send()
                .await;
        }
    }

    emit_job_progress(
        state,
        job_id,
        job.uploader_id,
        job.module_id,
        &job.provider,
        &job.ownership_mode,
        "rejected",
        0,
        "",
        "",
        note.trim(),
    );
    emit_moderation_count(state).await;
    state.cache.bump_video_gateway();
    Ok(())
}

pub async fn worker(state: AppState) {
    loop {
        let slot = state.priority.admit().await;
        match process_one_job(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "video_gateway worker error"),
        }
        drop(slot);
        tokio::time::sleep(Duration::from_secs(4)).await;
    }
}
