use super::{
    auth::{AdminSession, admin_session, require_same_origin},
    customer, media, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        chat_hub::{VideoGatewayEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        video_gateway::{self, VideoGatewaySettings},
    },
    state::AppState,
};
use askama::Template;
use axum::{
    Form,
    extract::{
        Extension, Multipart, Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use miropencart_templates::video_gateway::{
    AdminVideoGatewayTemplate, AdminVideoModerationQueuePartial, AuthorVideoConnectionView,
    SellerVideosJobsBlockTemplate, SellerVideosTemplate, VideoGatewaySettingsView, VideoJobView,
    VideoPlaylistEdgeView, VideoPoolView,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "vk_video" => "VK Видео",
        "rutube" => "RUTUBE",
        _ => "Видеохостинг",
    }
}

fn purpose_label(purpose: &str) -> &'static str {
    match purpose {
        "module_review" => "Видеообзор модуля",
        "module_guide" => "Инструкция / настройка",
        "exchange_demo" => "Демо по Бирже",
        "news" => "Видео к новости",
        _ => "Видеоролик",
    }
}

fn ownership_label(mode: &str) -> &'static str {
    match mode {
        "author_oauth" => "Личный канал автора (OAuth)",
        "platform_pool" => "Пул площадки (с карантином)",
        _ => "Гибридный шлюз",
    }
}

fn job_status_label(status: &str) -> &'static str {
    match status {
        "queued" => "В очереди",
        "uploading" => "Загрузка на хостинг",
        "processing" => "Транскодинг на хостинге",
        "awaiting_moderation" => "В карантине · на проверке",
        "approved" => "Опубликован в каталоге",
        "rejected" => "Отклонён модератором",
        "failed" => "Ошибка загрузки",
        _ => "Неизвестно",
    }
}

fn hx_toast(mut resp: Response, message: &str, tone: &str) -> Response {
    let payload = serde_json::json!({
        "miro:toast": {
            "message": message,
            "tone": tone,
        }
    })
    .to_string();
    if let Ok(val) = HeaderValue::from_str(&payload) {
        resp.headers_mut()
            .insert(HeaderName::from_static("hx-trigger"), val);
    }
    resp
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct NoticeQuery {
    notice: String,
}

async fn current_uploader(
    state: &AppState,
    headers: &HeaderMap,
    require_verified_author: bool,
) -> Result<(Uuid, bool), AppError> {
    if let Some(admin) = admin_session(state, headers).await? {
        return Ok((admin.user_id, true));
    }
    if require_verified_author {
        return Ok((media::seller_id(state, headers).await?, false));
    }
    let user = customer::current(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    Ok((user.id, false))
}

#[derive(sqlx::FromRow)]
struct JobRow {
    id: Uuid,
    uploader_name: String,
    module_id: Option<Uuid>,
    module_title: String,
    ownership_mode: String,
    provider: String,
    title: String,
    purpose: String,
    status: String,
    progress_pct: i16,
    embed_url: String,
    public_url: String,
    poster_url: String,
    file_size_bytes: i64,
    last_error: String,
    moderation_note: String,
    created_at: String,
}

fn map_job_view(r: JobRow) -> VideoJobView {
    VideoJobView {
        id: r.id.to_string(),
        uploader_name: r.uploader_name,
        module_id: r.module_id.map(|m| m.to_string()).unwrap_or_default(),
        module_title: r.module_title,
        ownership_label: ownership_label(&r.ownership_mode),
        ownership_mode: r.ownership_mode,
        provider_label: provider_label(&r.provider),
        provider: r.provider,
        title: r.title,
        purpose_label: purpose_label(&r.purpose),
        purpose: r.purpose,
        status_label: job_status_label(&r.status),
        status: r.status,
        progress_pct: r.progress_pct,
        embed_url: r.embed_url,
        public_url: r.public_url,
        poster_url: r.poster_url,
        file_size_mb: format!("{:.1}", r.file_size_bytes as f64 / (1024.0 * 1024.0)),
        last_error: r.last_error,
        moderation_note: r.moderation_note,
        created_at: r.created_at,
    }
}

async fn load_user_jobs(state: &AppState, user_id: Uuid) -> Result<Vec<VideoJobView>, AppError> {
    let rows: Vec<JobRow> = sqlx::query_as(
        "SELECT j.id, coalesce(u.display_name, 'Автор') AS uploader_name, j.module_id,
                coalesce(m.title, '') AS module_title, j.ownership_mode, j.provider,
                j.title, j.purpose, j.status, j.progress_pct, j.embed_url, j.public_url,
                j.poster_url, j.file_size_bytes, j.last_error, j.moderation_note,
                to_char(j.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS created_at
         FROM video_upload_jobs j
         LEFT JOIN users u ON u.id = j.uploader_id
         LEFT JOIN modules m ON m.id = j.module_id
         WHERE j.uploader_id = $1
         ORDER BY j.created_at DESC, j.id DESC
         LIMIT 25",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().map(map_job_view).collect())
}

// ============================================================================
// SELLER / AUTHOR CABINET: /seller/videos + Upload + OAuth Link + WS
// ============================================================================

pub async fn seller_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<NoticeQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let settings = video_gateway::load_settings(&state).await?;
    let (user_id, is_admin) =
        current_uploader(&state, &headers, settings.require_verified_author).await?;

    let used_fut = async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)
             FROM video_upload_jobs
             WHERE uploader_id = $1
               AND created_at >= date_trunc('day', now() AT TIME ZONE 'Europe/Moscow') AT TIME ZONE 'Europe/Moscow'
               AND status <> 'failed'",
        )
        .bind(user_id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let conn_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT external_owner_id, display_name, playlist_id
             FROM video_author_connections
             WHERE user_id = $1 AND provider = 'vk_video'
               AND (expires_at IS NULL OR expires_at > now())",
        )
        .bind(user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)
    };
    let oauth_fut = async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM customer_oauth_config WHERE provider = 'vk' AND enabled AND client_id <> '')",
        )
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let modules_fut = async {
        if is_admin {
            sqlx::query_as::<_, (String, String)>(
                "SELECT id::text, title FROM modules ORDER BY updated_at DESC LIMIT 100",
            )
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        } else {
            sqlx::query_as::<_, (String, String)>(
                "SELECT id::text, title FROM modules WHERE seller_id = $1 ORDER BY updated_at DESC LIMIT 100",
            )
            .bind(user_id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
        }
    };
    let jobs_fut = load_user_jobs(&state, user_id);

    let (used_today, conn_row, vk_oauth_ready, modules, jobs) =
        tokio::try_join!(used_fut, conn_fut, oauth_fut, modules_fut, jobs_fut)?;

    let vk_connection = match conn_row {
        Some((ext_id, disp, pl)) => AuthorVideoConnectionView {
            provider: "vk_video".into(),
            provider_label: "VK Видео",
            connected: true,
            external_owner_id: ext_id,
            display_name: disp,
            playlist_id: pl,
            vk_oauth_ready,
        },
        None => AuthorVideoConnectionView {
            provider: "vk_video".into(),
            provider_label: "VK Видео",
            connected: false,
            external_owner_id: String::new(),
            display_name: String::new(),
            playlist_id: String::new(),
            vk_oauth_ready,
        },
    };

    Ok(visitor::no_store(HtmlTemplate(SellerVideosTemplate {
        lang,
        notice: q.notice,
        gateway_enabled: settings.enabled,
        max_file_mb: settings.max_file_mb,
        daily_quota: settings.daily_quota_per_user,
        used_today,
        prefer_author_oauth: settings.prefer_author_oauth,
        vk_connection,
        modules,
        jobs,
    })))
}

pub async fn seller_jobs_partial(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let settings = video_gateway::load_settings(&state).await?;
    let (user_id, _) = current_uploader(&state, &headers, settings.require_verified_author).await?;
    let jobs = load_user_jobs(&state, user_id).await?;
    Ok(visitor::no_store(HtmlTemplate(
        SellerVideosJobsBlockTemplate { jobs },
    )))
}

struct TempCleanupGuard {
    path: Option<String>,
}

impl Drop for TempCleanupGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub async fn seller_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let settings = video_gateway::load_settings(&state).await?;
    if !settings.enabled {
        return Err(AppError::BadRequest(
            "Видеошлюз временно отключён администратором площадки.".into(),
        ));
    }
    let (user_id, is_admin) =
        current_uploader(&state, &headers, settings.require_verified_author).await?;

    // Предварительная проверка суточной квоты ДО потоковой записи файла на диск (защита от исчерпания I/O)
    if !is_admin {
        let pre_today_count: i64 = sqlx::query_scalar(
            "SELECT count(*)
             FROM video_upload_jobs
             WHERE uploader_id = $1
               AND created_at >= date_trunc('day', now() AT TIME ZONE 'Europe/Moscow') AT TIME ZONE 'Europe/Moscow'
               AND status <> 'failed'",
        )
        .bind(user_id)
        .fetch_one(&state.db)
        .await?;
        if pre_today_count >= i64::from(settings.daily_quota_per_user) {
            return Err(AppError::BadRequest(format!(
                "Достигнут дневной лимит загрузок ({} видео в сутки).",
                settings.daily_quota_per_user
            )));
        }
    }

    let max_bytes = u64::try_from(settings.max_file_mb.max(10))
        .unwrap_or(250)
        .saturating_mul(1024 * 1024);

    let tmp_dir = video_gateway::temp_root(&state);
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("Cannot prepare video tmp dir: {e}")))?;

    let job_id = Uuid::now_v7();
    let mut module_id: Option<Uuid> = None;
    let mut title = String::new();
    let mut description = String::new();
    let mut purpose = "module_review".to_owned();
    let mut requested_provider = settings.default_provider.clone();
    let mut ownership_pref = "auto".to_owned();

    let mut original_filename = String::new();
    let mut temp_path_str = String::new();
    let mut file_size_bytes: u64 = 0;
    let mut sha256_hex = String::new();
    let mut cleanup_guard = TempCleanupGuard { path: None };

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Некорректный формат загрузки: {e}")))?
    {
        let field_name = field.name().unwrap_or_default().to_owned();
        if field_name == "file" {
            if !temp_path_str.is_empty() {
                return Err(AppError::BadRequest("Загрузите один видеофайл за раз.".into()));
            }
            original_filename = video_gateway::sanitize_upload_filename(
                field.file_name().unwrap_or("video.mp4"),
            );

            let Some(first_chunk) = field
                .chunk()
                .await
                .map_err(|e| AppError::BadRequest(format!("Ошибка чтения видеопотока: {e}")))?
            else {
                return Err(AppError::BadRequest("Выбран пустой видеофайл.".into()));
            };

            let mut head = first_chunk.to_vec();
            while head.len() < 16 {
                match field
                    .chunk()
                    .await
                    .map_err(|e| AppError::BadRequest(format!("Ошибка чтения заголовка файла: {e}")))?
                {
                    Some(more) => head.extend_from_slice(&more),
                    None => break,
                }
            }

            let Some(ext) = video_gateway::detect_video_container(&original_filename, &head) else {
                return Err(AppError::BadRequest(
                    "Поддерживаются только проверенные контейнеры MP4, MOV или WebM.".into(),
                ));
            };

            let target_path = tmp_dir.join(format!("{job_id}.{ext}"));
            let target_path_string = target_path.to_string_lossy().into_owned();
            cleanup_guard.path = Some(target_path_string.clone());

            let mut out = tokio::fs::File::create(&target_path)
                .await
                .map_err(|e| AppError::Internal(anyhow::anyhow!("Cannot create temp video: {e}")))?;
            let mut hasher = Sha256::new();

            file_size_bytes = file_size_bytes.saturating_add(head.len() as u64);
            if file_size_bytes > max_bytes {
                return Err(AppError::BadRequest(format!(
                    "Файл превышает лимит видеошлюза ({} МиБ).",
                    settings.max_file_mb
                )));
            }
            out.write_all(&head)
                .await
                .map_err(|e| AppError::Internal(anyhow::anyhow!("Video write error: {e}")))?;
            hasher.update(&head);

            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| AppError::BadRequest(format!("Сбой передачи видеопотока: {e}")))?
            {
                file_size_bytes = file_size_bytes.saturating_add(chunk.len() as u64);
                if file_size_bytes > max_bytes {
                    return Err(AppError::BadRequest(format!(
                        "Файл превышает лимит видеошлюза ({} МиБ).",
                        settings.max_file_mb
                    )));
                }
                out.write_all(&chunk)
                    .await
                    .map_err(|e| AppError::Internal(anyhow::anyhow!("Video write error: {e}")))?;
                hasher.update(&chunk);
            }
            out.flush()
                .await
                .map_err(|e| AppError::Internal(anyhow::anyhow!("Video flush error: {e}")))?;
            sha256_hex = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            temp_path_str = target_path_string;
        } else {
            let val = field
                .text()
                .await
                .map_err(|_| AppError::BadRequest("Некорректные поля формы.".into()))?;
            match field_name.as_str() {
                "module_id" => {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        module_id = Some(
                            Uuid::parse_str(trimmed)
                                .map_err(|_| AppError::BadRequest("Некорректный ID модуля.".into()))?,
                        );
                    }
                }
                "title" => title = val.trim().to_owned(),
                "description" => description = val.trim().to_owned(),
                "purpose" if video_gateway::valid_purpose(val.trim()) => {
                    purpose = val.trim().to_owned();
                }
                "provider" if video_gateway::valid_provider(val.trim()) || val.trim() == "auto" => {
                    if val.trim() != "auto" {
                        requested_provider = val.trim().to_owned();
                    }
                }
                "ownership_preference" => {
                    ownership_pref = val.trim().to_owned();
                }
                _ => {}
            }
        }
    }

    if temp_path_str.is_empty() {
        return Err(AppError::BadRequest("Выберите видеофайл MP4, MOV или WebM.".into()));
    }
    if title.is_empty() || title.chars().count() > 160 || description.chars().count() > 2000 {
        return Err(AppError::BadRequest(
            "Укажите название ролика (до 160 символов) и описание (до 2000).".into(),
        ));
    }

    let mut tx = state.db.begin().await?;

    // Транзакционная блокировка по пользователю защищает одновременно от дублей по SHA-256 и параллельного обхода суточной квоты
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('vg_quota:' || $1::text))")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    // Дедупликация по SHA-256 (Index-Only Scan по idx_video_upload_jobs_sha) внутри транзакционной блокировки
    let existing_dup: Option<(String, String)> = sqlx::query_as(
        "SELECT status, public_url
         FROM video_upload_jobs
         WHERE uploader_id = $1 AND sha256_hex = $2
           AND status IN ('queued', 'uploading', 'processing', 'awaiting_moderation', 'approved')
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .bind(user_id)
    .bind(&sha256_hex)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((dup_status, dup_url)) = existing_dup {
        drop(tx);
        // TempCleanupGuard автоматически удалит временный файл
        let msg = if dup_status == "approved" && !dup_url.is_empty() {
            format!("Этот видеофайл уже загружен и опубликован: {dup_url}")
        } else {
            "Этот видеофайл уже находится в очереди или на проверке видеошлюза.".to_owned()
        };
        if headers.contains_key("hx-request") {
            let jobs = load_user_jobs(&state, user_id).await?;
            let html = SellerVideosJobsBlockTemplate { jobs }
                .render()
                .map_err(anyhow::Error::from)?;
            return Ok(hx_toast(Html(html).into_response(), &msg, "info"));
        }
        return Ok(Redirect::to("/seller/videos?notice=duplicate").into_response());
    }

    if !is_admin {
        let today_count: i64 = sqlx::query_scalar(
            "SELECT count(*)
             FROM video_upload_jobs
             WHERE uploader_id = $1
               AND created_at >= date_trunc('day', now() AT TIME ZONE 'Europe/Moscow') AT TIME ZONE 'Europe/Moscow'
               AND status <> 'failed'",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        if today_count >= i64::from(settings.daily_quota_per_user) {
            return Err(AppError::BadRequest(format!(
                "Достигнут дневной лимит загрузок ({} видео в сутки).",
                settings.daily_quota_per_user
            )));
        }
    }

    // Проверяем владение модулем (админу разрешено загружать видео для любого модуля) и получаем slug категории для графа плейлистов
    let mut category_slug = String::new();
    if let Some(mid) = module_id {
        let cat_slug: Option<String> = if is_admin {
            sqlx::query_scalar(
                "SELECT c.slug
                 FROM modules m
                 JOIN categories c ON c.id = m.category_id
                 WHERE m.id = $1",
            )
            .bind(mid)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            sqlx::query_scalar(
                "SELECT c.slug
                 FROM modules m
                 JOIN categories c ON c.id = m.category_id
                 WHERE m.id = $1 AND m.seller_id = $2",
            )
            .bind(mid)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
        };
        category_slug = cat_slug.ok_or(AppError::Forbidden)?;
    }

    // Гибридный выбор маршрута: OAuth автора -> иначе Пул площадки через PG19 resolve_video_route()
    let has_author_oauth: Option<(String,)> = if ownership_pref != "platform_pool"
        && (settings.prefer_author_oauth || ownership_pref == "author_oauth")
    {
        sqlx::query_as(
            "SELECT playlist_id
             FROM video_author_connections
             WHERE user_id = $1 AND provider = $2
               AND (expires_at IS NULL OR expires_at > now())",
        )
        .bind(user_id)
        .bind(&requested_provider)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };

    let (ownership_mode, final_provider, pool_id, playlist_id) =
        if let Some((author_playlist,)) = has_author_oauth {
            (
                "author_oauth".to_owned(),
                requested_provider,
                None::<Uuid>,
                author_playlist,
            )
        } else {
            if ownership_pref == "author_oauth" {
                return Err(AppError::BadRequest(
                    "Сначала подключите личный канал в разделе «Видео».".into(),
                ));
            }
            #[derive(sqlx::FromRow)]
            struct RouteChoice {
                pool_id: Uuid,
                provider: String,
                playlist_external_id: String,
            }
            let route: Option<RouteChoice> = sqlx::query_as(
                "SELECT pool_id, provider, playlist_external_id
                 FROM resolve_video_route($1, $2, $3)",
            )
            .bind(&category_slug)
            .bind(&purpose)
            .bind(&requested_provider)
            .fetch_optional(&mut *tx)
            .await?;

            let route = match route {
                Some(r) => r,
                None => {
                    // Fallback по любому доступному провайдеру если выбранный заполнен
                    sqlx::query_as(
                        "SELECT pool_id, provider, playlist_external_id
                         FROM resolve_video_route($1, $2, '')",
                    )
                    .bind(&category_slug)
                    .bind(&purpose)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(|| {
                        AppError::BadRequest(
                            "Свободные пулы видеохостинга не настроены или заполнены. Попробуйте подключить личный канал или обратитесь к администратору.".into(),
                        )
                    })?
                }
            };

            let reserved: Option<Uuid> = sqlx::query_scalar(
                "UPDATE video_hosting_pools
                 SET current_videos = current_videos + 1, updated_at = now()
                 WHERE id = $1 AND enabled AND current_videos < max_videos
                 RETURNING id",
            )
            .bind(route.pool_id)
            .fetch_optional(&mut *tx)
            .await?;
            if reserved.is_none() {
                return Err(AppError::BadRequest(
                    "Выбранный пул видеохостинга только что достиг лимита. Повторите загрузку.".into(),
                ));
            }

            (
                "platform_pool".to_owned(),
                route.provider,
                Some(route.pool_id),
                route.playlist_external_id,
            )
        };

    sqlx::query(
        "INSERT INTO video_upload_jobs (
            id, uploader_id, module_id, ownership_mode, provider, pool_id, playlist_id,
            title, description, purpose, status, progress_pct, original_filename,
            file_size_bytes, sha256_hex, temp_file_path
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'queued', 5, $11, $12, $13, $14)",
    )
    .bind(job_id)
    .bind(user_id)
    .bind(module_id)
    .bind(&ownership_mode)
    .bind(&final_provider)
    .bind(pool_id)
    .bind(&playlist_id)
    .bind(&title)
    .bind(&description)
    .bind(&purpose)
    .bind(&original_filename)
    .bind(i64::try_from(file_size_bytes).unwrap_or(0))
    .bind(&sha256_hex)
    .bind(&temp_path_str)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    // Файл успешно передан воркеру — отключаем удаление при Drop
    cleanup_guard.path = None;
    state.cache.bump_video_gateway();

    state.chat_hub.publish_video_user(
        user_id,
        VideoGatewayEvent::JobProgress {
            job_id: job_id.to_string(),
            uploader_id: user_id.to_string(),
            module_id: module_id.map(|m| m.to_string()).unwrap_or_default(),
            provider: final_provider,
            ownership_mode,
            status: "queued".into(),
            progress_pct: 5,
            embed_url: String::new(),
            public_url: String::new(),
            last_error: String::new(),
        },
    );

    if headers.contains_key("hx-request") {
        let jobs = load_user_jobs(&state, user_id).await?;
        let html = SellerVideosJobsBlockTemplate { jobs }
            .render()
            .map_err(anyhow::Error::from)?;
        return Ok(hx_toast(
            Html(html).into_response(),
            "Видео принято в очередь шлюза",
            "success",
        ));
    }
    Ok(Redirect::to("/seller/videos?notice=queued").into_response())
}

#[derive(Deserialize)]
pub struct ConnectAuthorTokenForm {
    external_owner_id: String,
    display_name: String,
    playlist_id: String,
    access_token: String,
}

pub async fn seller_connect_vk(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ConnectAuthorTokenForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let settings = video_gateway::load_settings(&state).await?;
    let (user_id, _) = current_uploader(&state, &headers, settings.require_verified_author).await?;
    let tok = form.access_token.trim();
    if tok.len() < 10 || tok.len() > 1024 {
        return Err(AppError::BadRequest("Укажите корректный токен доступа VK Видео.".into()));
    }
    let owner_clean = form.external_owner_id.trim();
    if !owner_clean.is_empty() && owner_clean.parse::<i64>().is_err() {
        return Err(AppError::BadRequest(
            "ID владельца/сообщества VK должен быть числом (например, -220001234 или ID профиля).".into(),
        ));
    }
    let sealed = video_gateway::seal_author_token("vk_video", user_id, tok).map_err(|e| {
        AppError::BadRequest(format!("Не удалось зашифровать токен автора: {e}"))
    })?;

    sqlx::query(
        "INSERT INTO video_author_connections
            (user_id, provider, external_owner_id, display_name, playlist_id, access_token_ciphertext)
         VALUES ($1, 'vk_video', $2, $3, $4, $5)
         ON CONFLICT (user_id, provider) DO UPDATE SET
            external_owner_id = excluded.external_owner_id,
            display_name = excluded.display_name,
            playlist_id = excluded.playlist_id,
            access_token_ciphertext = excluded.access_token_ciphertext,
            expires_at = NULL,
            updated_at = now()",
    )
    .bind(user_id)
    .bind(owner_clean)
    .bind(form.display_name.trim())
    .bind(form.playlist_id.trim())
    .bind(sealed)
    .execute(&state.db)
    .await?;

    Ok(Redirect::to("/seller/videos?notice=vk_connected"))
}

pub async fn seller_disconnect(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !video_gateway::valid_provider(&provider) {
        return Err(AppError::NotFound);
    }
    let settings = video_gateway::load_settings(&state).await?;
    let (user_id, _) = current_uploader(&state, &headers, settings.require_verified_author).await?;
    sqlx::query("DELETE FROM video_author_connections WHERE user_id = $1 AND provider = $2")
        .bind(user_id)
        .bind(&provider)
        .execute(&state.db)
        .await?;
    Ok(Redirect::to("/seller/videos?notice=disconnected"))
}

// ============================================================================
// WEBSOCKETS: /ws/video-jobs (Author) & /admin/video-gateway/ws (Admin)
// ============================================================================

pub async fn ws_user_jobs(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user_id = if let Some(admin) = admin_session(&state, &headers).await? {
        admin.user_id
    } else {
        customer::current(&state, &headers)
            .await?
            .ok_or(AppError::Unauthorized)?
            .id
    };
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен для WebSocket видеошлюза.",
        "video_ws_cap",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_user_video_ws(socket, state, user_id, permit)
    }))
}

async fn serve_user_video_ws(
    mut socket: WebSocket,
    state: AppState,
    user_id: Uuid,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_video_user(user_id);

    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            evt = sub.recv() => {
                match evt {
                    Ok(ev) => {
                        if let Ok(json) = serde_json::to_string(&ev)
                            && socket.send(WsMessage::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"vg"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(d))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(d)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

pub async fn ws_admin_jobs(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен для WebSocket видеошлюза.",
        "video_admin_ws_cap",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_admin_video_ws(socket, state, permit)
    }))
}

async fn serve_admin_video_ws(
    mut socket: WebSocket,
    state: AppState,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_video_admin();
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            evt = sub.recv() => {
                match evt {
                    Ok(ev) => {
                        if let Ok(json) = serde_json::to_string(&ev)
                            && socket.send(WsMessage::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"vga"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(d))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(d)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

// ============================================================================
// ADMIN VIDEO GATEWAY CONSOLE: /admin/video-gateway
// ============================================================================

async fn load_moderation_queue(state: &AppState) -> Result<Vec<VideoJobView>, AppError> {
    let mod_rows: Vec<JobRow> = sqlx::query_as(
        "SELECT j.id, coalesce(u.display_name, 'Автор') AS uploader_name, j.module_id,
                coalesce(m.title, '') AS module_title, j.ownership_mode, j.provider,
                j.title, j.purpose, j.status, j.progress_pct, j.embed_url, j.public_url,
                j.poster_url, j.file_size_bytes, j.last_error, j.moderation_note,
                to_char(j.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS created_at
         FROM video_upload_jobs j
         LEFT JOIN users u ON u.id = j.uploader_id
         LEFT JOIN modules m ON m.id = j.module_id
         WHERE j.status = 'awaiting_moderation'
         ORDER BY j.created_at DESC, j.id DESC
         LIMIT 50",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(mod_rows.into_iter().map(map_job_view).collect())
}

pub async fn admin_queue_partial(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let moderation_queue = load_moderation_queue(&state).await?;
    Ok(visitor::no_store(HtmlTemplate(
        AdminVideoModerationQueuePartial { moderation_queue },
    )))
}

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_actor): Extension<AdminSession>,
    Query(q): Query<NoticeQuery>,
) -> Result<impl IntoResponse, AppError> {
    #[derive(sqlx::FromRow)]
    struct PoolRow {
        id: Uuid,
        provider: String,
        label: String,
        owner_id: i64,
        has_token: bool,
        max_videos: i32,
        current_videos: i32,
        quarantine_album_id: String,
        enabled: bool,
        priority: i32,
        last_error: String,
    }
    #[derive(sqlx::FromRow)]
    struct PlRow {
        id: Uuid,
        category_slug: String,
        purpose: String,
        pool_id: Uuid,
        pool_label: String,
        playlist_external_id: String,
        playlist_title: String,
        weight: i32,
    }

    let settings_fut = video_gateway::load_settings(&state);
    let pools_fut = async {
        sqlx::query_as::<_, PoolRow>(
            "SELECT id, provider, label, owner_id, (token_ciphertext IS NOT NULL) AS has_token,
                    max_videos, current_videos, quarantine_album_id, enabled, priority, last_error
             FROM video_hosting_pools
             ORDER BY priority ASC, id ASC",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let playlists_fut = async {
        sqlx::query_as::<_, PlRow>(
            "SELECT g.id, g.category_slug, g.purpose, g.pool_id, p.label AS pool_label,
                    g.playlist_external_id, g.playlist_title, g.weight
             FROM video_playlist_graph g
             JOIN video_hosting_pools p ON p.id = g.pool_id
             ORDER BY g.purpose, g.weight DESC, g.id ASC",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let mod_fut = load_moderation_queue(&state);
    let recent_fut = async {
        sqlx::query_as::<_, JobRow>(
            "SELECT j.id, coalesce(u.display_name, 'Автор') AS uploader_name, j.module_id,
                    coalesce(m.title, '') AS module_title, j.ownership_mode, j.provider,
                    j.title, j.purpose, j.status, j.progress_pct, j.embed_url, j.public_url,
                    j.poster_url, j.file_size_bytes, j.last_error, j.moderation_note,
                    to_char(j.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS created_at
             FROM video_upload_jobs j
             LEFT JOIN users u ON u.id = j.uploader_id
             LEFT JOIN modules m ON m.id = j.module_id
             ORDER BY j.created_at DESC, j.id DESC
             LIMIT 40",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let cats_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT slug, name_ru FROM categories WHERE published ORDER BY sort_order, name_ru",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };

    let (settings, pool_rows, pl_rows, moderation_queue, recent_rows, categories): (
        VideoGatewaySettings,
        Vec<PoolRow>,
        Vec<PlRow>,
        Vec<VideoJobView>,
        Vec<JobRow>,
        Vec<(String, String)>,
    ) = tokio::try_join!(settings_fut, pools_fut, playlists_fut, mod_fut, recent_fut, cats_fut)?;

    let settings_view = VideoGatewaySettingsView {
        enabled: settings.enabled,
        require_verified_author: settings.require_verified_author,
        require_premoderation: settings.require_premoderation,
        prefer_author_oauth: settings.prefer_author_oauth,
        default_provider: settings.default_provider,
        max_file_mb: settings.max_file_mb,
        max_duration_secs: settings.max_duration_secs,
        daily_quota_per_user: settings.daily_quota_per_user,
        quarantine_default_title: settings.quarantine_default_title,
    };

    let pools = pool_rows
        .into_iter()
        .map(|p| {
            let pct = if p.max_videos > 0 {
                ((p.current_videos as i64 * 100) / p.max_videos as i64).clamp(0, 100) as i32
            } else {
                0
            };
            VideoPoolView {
                id: p.id.to_string(),
                provider_label: provider_label(&p.provider),
                provider: p.provider,
                label: p.label,
                owner_id: p.owner_id,
                has_token: p.has_token,
                max_videos: p.max_videos,
                current_videos: p.current_videos,
                utilization_pct: pct,
                quarantine_album_id: p.quarantine_album_id,
                enabled: p.enabled,
                priority: p.priority,
                last_error: p.last_error,
            }
        })
        .collect();

    let playlists = pl_rows
        .into_iter()
        .map(|pl| VideoPlaylistEdgeView {
            id: pl.id.to_string(),
            category_slug: pl.category_slug,
            purpose_label: purpose_label(&pl.purpose),
            purpose: pl.purpose,
            pool_id: pl.pool_id.to_string(),
            pool_label: pl.pool_label,
            playlist_external_id: pl.playlist_external_id,
            playlist_title: pl.playlist_title,
            weight: pl.weight,
        })
        .collect();

    let recent_jobs = recent_rows.into_iter().map(map_job_view).collect();

    Ok(visitor::no_store(HtmlTemplate(AdminVideoGatewayTemplate {
        lang,
        notice: q.notice,
        settings: settings_view,
        pools,
        playlists,
        moderation_queue,
        recent_jobs,
        categories,
    })))
}

#[derive(Deserialize)]
pub struct SaveVideoSettingsForm {
    enabled: Option<String>,
    require_verified_author: Option<String>,
    require_premoderation: Option<String>,
    prefer_author_oauth: Option<String>,
    default_provider: String,
    max_file_mb: i32,
    max_duration_secs: i32,
    daily_quota_per_user: i32,
    quarantine_default_title: String,
}

pub async fn admin_save_settings(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<SaveVideoSettingsForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !video_gateway::valid_provider(&form.default_provider)
        || !(10..=1024).contains(&form.max_file_mb)
        || !(15..=3600).contains(&form.max_duration_secs)
        || !(1..=50).contains(&form.daily_quota_per_user)
    {
        return Err(AppError::BadRequest(
            "Проверьте лимиты размера (10–1024 МиБ), длительности и суточной квоты.".into(),
        ));
    }

    sqlx::query(
        "UPDATE video_gateway_settings
         SET enabled = $1, require_verified_author = $2, require_premoderation = $3,
             prefer_author_oauth = $4, default_provider = $5, max_file_mb = $6,
             max_duration_secs = $7, daily_quota_per_user = $8, quarantine_default_title = $9,
             updated_at = now()
         WHERE singleton = true",
    )
    .bind(form.enabled.is_some())
    .bind(form.require_verified_author.is_some())
    .bind(form.require_premoderation.is_some())
    .bind(form.prefer_author_oauth.is_some())
    .bind(form.default_provider.trim())
    .bind(form.max_file_mb)
    .bind(form.max_duration_secs)
    .bind(form.daily_quota_per_user)
    .bind(form.quarantine_default_title.trim())
    .execute(&state.db)
    .await?;

    state.cache.bump_video_gateway();
    Ok(Redirect::to("/admin/video-gateway?notice=settings_saved"))
}

#[derive(Deserialize)]
pub struct UpsertPoolForm {
    id: Option<String>,
    provider: String,
    label: String,
    owner_id: i64,
    token: Option<String>,
    max_videos: i32,
    quarantine_album_id: String,
    priority: i32,
    enabled: Option<String>,
}

pub async fn admin_upsert_pool(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<UpsertPoolForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let provider = form.provider.trim();
    let edit_id = form
        .id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| AppError::BadRequest("Некорректный ID пула.".into()))?;

    let (effective_provider, existing_current) = if let Some(id) = edit_id {
        let existing: Option<(String, i32)> = sqlx::query_as(
            "SELECT provider, current_videos FROM video_hosting_pools WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
        existing.ok_or(AppError::NotFound)?
    } else {
        (provider.to_owned(), 0)
    };

    if !video_gateway::valid_provider(&effective_provider)
        || form.label.trim().is_empty()
        || form.label.chars().count() > 80
        || !(1..=10_000).contains(&form.max_videos)
    {
        return Err(AppError::BadRequest(
            "Проверьте провайдера, название пула и лимит роликов (1–10 000).".into(),
        ));
    }
    if form.max_videos < existing_current {
        return Err(AppError::BadRequest(format!(
            "Лимит роликов ({}) не может быть меньше уже занятых слотов ({existing_current}).",
            form.max_videos
        )));
    }

    let sealed = if let Some(tok) = form.token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(video_gateway::seal_pool_token(&effective_provider, tok).map_err(|e| {
            AppError::BadRequest(format!("Не удалось зашифровать токен пула: {e}"))
        })?)
    } else {
        None
    };

    if let Some(id) = edit_id {
        sqlx::query(
            "UPDATE video_hosting_pools
             SET label = $2, owner_id = $3,
                 token_ciphertext = coalesce($4, token_ciphertext),
                 max_videos = $5, quarantine_album_id = $6, priority = $7,
                 enabled = $8, generation = uuidv7(), updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(form.label.trim())
        .bind(form.owner_id)
        .bind(sealed)
        .bind(form.max_videos)
        .bind(form.quarantine_album_id.trim())
        .bind(form.priority.clamp(1, 1000))
        .bind(form.enabled.is_some())
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO video_hosting_pools
                (provider, label, owner_id, token_ciphertext, max_videos,
                 quarantine_album_id, priority, enabled)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(&effective_provider)
        .bind(form.label.trim())
        .bind(form.owner_id)
        .bind(sealed)
        .bind(form.max_videos)
        .bind(form.quarantine_album_id.trim())
        .bind(form.priority.clamp(1, 1000))
        .bind(form.enabled.is_some())
        .execute(&state.db)
        .await?;
    }

    state.cache.bump_video_gateway();
    Ok(Redirect::to("/admin/video-gateway?notice=pool_saved"))
}

#[derive(Deserialize)]
pub struct TogglePoolForm {
    enabled: String,
}

pub async fn admin_toggle_pool(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<TogglePoolForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let next_enabled = form.enabled == "1" || form.enabled == "true";
    let res = sqlx::query(
        "UPDATE video_hosting_pools SET enabled = $2, generation = uuidv7(), updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(next_enabled)
    .execute(&state.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    state.cache.bump_video_gateway();

    if headers.contains_key("hx-request") {
        let next_val = if next_enabled { "0" } else { "1" };
        let btn_label = if next_enabled { "Отключить" } else { "Включить" };
        let btn_cls = if next_enabled { "secondary-button" } else { "primary-button" };
        let html = format!(
            "<form id=\"pool-toggle-{id}\" method=\"post\" action=\"/admin/video-gateway/pools/{id}/toggle\" \
                   hx-post=\"/admin/video-gateway/pools/{id}/toggle\" hx-target=\"#pool-toggle-{id}\" hx-swap=\"outerMorph\">\
               <input type=\"hidden\" name=\"enabled\" value=\"{next_val}\">\
               <button type=\"submit\" class=\"{btn_cls} text-xs\">{btn_label}</button>\
             </form>"
        );
        return Ok(hx_toast(
            Html(html).into_response(),
            if next_enabled { "Пул включён" } else { "Пул приостановлен" },
            "success",
        ));
    }
    Ok(Redirect::to("/admin/video-gateway?notice=pool_toggled").into_response())
}

#[derive(Deserialize)]
pub struct AddPlaylistForm {
    category_slug: String,
    purpose: String,
    pool_id: Uuid,
    playlist_external_id: String,
    playlist_title: String,
    weight: i32,
}

pub async fn admin_add_playlist(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AddPlaylistForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !video_gateway::valid_purpose(form.purpose.trim())
        || form.playlist_title.trim().is_empty()
        || form.playlist_title.chars().count() > 120
    {
        return Err(AppError::BadRequest(
            "Проверьте назначение ролика и название плейлиста.".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO video_playlist_graph
            (category_slug, purpose, pool_id, playlist_external_id, playlist_title, weight)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (category_slug, purpose, pool_id, playlist_external_id) DO UPDATE SET
            playlist_title = excluded.playlist_title,
            weight = excluded.weight,
            enabled = true",
    )
    .bind(form.category_slug.trim())
    .bind(form.purpose.trim())
    .bind(form.pool_id)
    .bind(form.playlist_external_id.trim())
    .bind(form.playlist_title.trim())
    .bind(form.weight.clamp(1, 10000))
    .execute(&state.db)
    .await?;

    state.cache.bump_video_gateway();
    Ok(Redirect::to("/admin/video-gateway?notice=playlist_saved"))
}

pub async fn admin_delete_playlist(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    sqlx::query("DELETE FROM video_playlist_graph WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    state.cache.bump_video_gateway();
    Ok(Redirect::to("/admin/video-gateway?notice=playlist_deleted"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ModerateJobForm {
    note: String,
}

pub async fn admin_approve_job(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ModerateJobForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    video_gateway::approve_job(&state, id, actor.user_id, &form.note).await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_toast(
            Html(format!(
                "<p id=\"mod-job-{id}\" class=\"rounded-lg border border-emerald-200 bg-emerald-50 px-3 py-2 text-xs font-medium text-emerald-900\">Видео одобрено и перенесено в открытый плейлист.</p>"
            ))
            .into_response(),
            "Видео одобрено и опубликовано",
            "success",
        ));
    }
    Ok(Redirect::to("/admin/video-gateway?notice=approved").into_response())
}

pub async fn admin_reject_job(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ModerateJobForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let reason = if form.note.trim().is_empty() {
        "Видео отклонено модератором."
    } else {
        form.note.trim()
    };
    video_gateway::reject_job(&state, id, actor.user_id, reason).await?;
    if headers.contains_key("hx-request") {
        return Ok(hx_toast(
            Html(format!(
                "<p id=\"mod-job-{id}\" class=\"rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs font-medium text-rose-900\">Видео удалено с хостинга, слот пула освобождён.</p>"
            ))
            .into_response(),
            "Видео отклонено и удалено",
            "info",
        ));
    }
    Ok(Redirect::to("/admin/video-gateway?notice=rejected").into_response())
}
