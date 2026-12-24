//! Owner Multi-S3 & Local Storage Routing + Backup Management Console (`/admin/storage`).

use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AdminStorageAuditRow, AdminStorageBackupRunRow, AdminStorageTargetRow, AdminStorageTemplate,
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    admin_access::OWNER,
    auth::{AdminSession, require_same_origin},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{oauth_secret, storage_hub},
    state::AppState,
};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct StorageNoticeQuery {
    pub notice: String,
    pub error: String,
    pub latency: Option<i32>,
    pub queued: Option<i64>,
}

fn notice_message(q: &StorageNoticeQuery) -> (String, String) {
    let ok = match q.notice.as_str() {
        "policy_saved" => "Политика маршрутизации хранилищ и бэкапов сохранена.".to_owned(),
        "target_saved" => "Параметры S3-хранилища сохранены.".to_owned(),
        "target_toggled" => "Состояние S3-хранилища обновлено.".to_owned(),
        "target_deleted" => "S3-хранилище удалено.".to_owned(),
        "test_ok" => format!(
            "Проверка S3 прошла успешно: List + PUT + GET + DELETE за {} мс.",
            q.latency.unwrap_or(0)
        ),
        "sync_queued" => format!(
            "Синхронизация запущена: поставлено в очередь {} объектов, фоновый воркер уже выполняет загрузку.",
            q.queued.unwrap_or(0)
        ),
        "backup_done" => "Резервное копирование выполнено — детали отражены в журнале ниже.".to_owned(),
        "retried" => "Сбойные задания синхронизации возвращены в очередь.".to_owned(),
        _ => String::new(),
    };
    let err = if !q.error.trim().is_empty() {
        q.error.trim().chars().take(280).collect()
    } else {
        String::new()
    };
    (ok, err)
}

async fn invalidate_storage_everywhere(state: &AppState) {
    storage_hub::invalidate_cache().await;
    let _ = sqlx::query("SELECT pg_notify('miro_cache_epochs', 'storage')")
        .execute(&state.db)
        .await;
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for byte in s.as_bytes() {
        if matches!(
            *byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
        ) {
            out.push(*byte as char);
        } else if *byte == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

pub async fn index(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<StorageNoticeQuery>,
) -> Result<Response, AppError> {
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }

    let encryption_ready = oauth_secret::configured();

    let snap_fut = storage_hub::fetch_snapshot_uncached(&state.db);
    let counts_fut = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM module_release_files),
                (SELECT count(*) FROM media_images)",
    )
    .fetch_one(&state.db);
    let rep_counts_fut = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT count(*) FILTER (WHERE state IN ('pending', 'uploading')),
                count(*) FILTER (WHERE state = 'synced'),
                count(*) FILTER (WHERE state = 'failed')
         FROM storage_object_replicas",
    )
    .fetch_one(&state.db);
    let last_backup_fut = sqlx::query_scalar::<_, Option<String>>(
        "SELECT to_char(last_auto_backup_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM storage_policy WHERE id = 1",
    )
    .fetch_optional(&state.db);
    #[allow(clippy::type_complexity)]
    let target_meta_fut = sqlx::query_as::<_, (
        Uuid,
        Option<bool>,
        Option<String>,
        Option<i32>,
        String,
        i64,
        i64,
        i64,
    )>(
        "WITH agg AS (
             SELECT target_id,
                    count(*) FILTER (WHERE state = 'synced') AS synced_cnt,
                    count(*) FILTER (WHERE state IN ('pending', 'uploading')) AS pending_cnt,
                    count(*) FILTER (WHERE state = 'failed') AS failed_cnt
             FROM storage_object_replicas
             GROUP BY target_id
         )
         SELECT t.id,
                t.last_test_ok,
                to_char(t.last_test_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                t.last_test_latency_ms,
                t.last_test_error,
                coalesce(a.synced_cnt, 0),
                coalesce(a.pending_cnt, 0),
                coalesce(a.failed_cnt, 0)
         FROM storage_targets t
         LEFT JOIN agg a ON a.target_id = t.id",
    )
    .fetch_all(&state.db);

    let (snap, counts_res, rep_counts_res, last_backup_res, target_meta_res) = tokio::join!(
        snap_fut,
        counts_fut,
        rep_counts_fut,
        last_backup_fut,
        target_meta_fut
    );
    let (release_files_count, media_files_count) = counts_res?;
    let (pending_replicas, synced_replicas, failed_replicas) = rep_counts_res?;
    let last_backup_at = last_backup_res.ok().flatten().flatten();
    let target_meta = target_meta_res?;

    let mut target_rows = Vec::with_capacity(snap.targets.len());
    for t in &snap.targets {
        let meta = target_meta.iter().find(|m| m.0 == t.id);
        let (test_ok, tested_at, latency_ms, test_error, synced_cnt, pending_cnt, failed_cnt) =
            match meta {
                Some((_, ok, at, lat, err, sc, pc, fc)) => (
                    *ok,
                    at.clone().unwrap_or_default(),
                    *lat,
                    err.clone(),
                    *sc,
                    *pc,
                    *fc,
                ),
                None => (None, String::new(), None, String::new(), 0, 0, 0),
            };
        let is_primary = snap.policy.primary_target_id == Some(t.id);
        target_rows.push(AdminStorageTargetRow {
            id: t.id.to_string(),
            slug: t.slug.clone(),
            title: t.title.clone(),
            provider: t.provider.clone(),
            provider_label: storage_hub::provider_label_ru(&t.provider).to_owned(),
            endpoint_url: t.endpoint_url.clone(),
            region: t.region.clone(),
            bucket: t.bucket.clone(),
            key_prefix: t.key_prefix.trim_end_matches('/').to_owned(),
            path_style: t.path_style,
            access_key_id: t.access_key_id.clone(),
            has_secret: t.secret_key_cipher.len() >= 28,
            public_base_url: t.public_base_url.clone(),
            enabled: t.enabled,
            role_write: t.role_write,
            role_backup: t.role_backup,
            use_for_releases: t.use_for_releases,
            use_for_media: t.use_for_media,
            priority: t.priority,
            is_primary,
            test_state: match test_ok {
                Some(true) => "ok".to_owned(),
                Some(false) => "err".to_owned(),
                None => "none".to_owned(),
            },
            tested_at,
            latency_label: latency_ms.map_or_else(String::new, |ms| format!("{ms} мс")),
            test_error,
            synced_count: synced_cnt,
            pending_count: pending_cnt,
            failed_count: failed_cnt,
        });
    }

    let backup_runs_raw: Vec<(Uuid, String, String, i32, i32, i32, i32, i32, i64, String, String, String)> = sqlx::query_as(
        "SELECT id, trigger_kind, status, targets_count, total_objects,
                uploaded_objects, skipped_objects, failed_objects, bytes_transferred,
                manifest_key, summary,
                to_char(started_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM storage_backup_runs
         ORDER BY started_at DESC
         LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;

    let backup_runs = backup_runs_raw
        .into_iter()
        .map(
            |(
                id,
                trigger_kind,
                status,
                targets_count,
                total_objects,
                uploaded_objects,
                skipped_objects,
                failed_objects,
                bytes_transferred,
                manifest_key,
                summary,
                started_at,
            )| AdminStorageBackupRunRow {
                id: id.to_string(),
                trigger_label: if trigger_kind == "scheduled" {
                    "По расписанию".to_owned()
                } else {
                    "Вручную".to_owned()
                },
                status_label: match status.as_str() {
                    "completed" => "Выполнено",
                    "partial" => "Частично",
                    "failed" => "Ошибка",
                    _ => "В процессе",
                }
                .to_owned(),
                status,
                targets_count,
                total_objects,
                uploaded_objects,
                skipped_objects,
                failed_objects,
                size_mb: format!("{:.2}", bytes_transferred as f64 / 1_048_576.0),
                manifest_key,
                summary,
                started_at,
            },
        )
        .collect();

    let audit_raw: Vec<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT a.action,
                coalesce(t.title, ''),
                a.details::text,
                to_char(a.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM storage_audit_log a
         LEFT JOIN storage_targets t ON t.id = a.target_id
         ORDER BY a.created_at DESC
         LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;

    let audit_log = audit_raw
        .into_iter()
        .map(|(action, target_title, details, created_at)| AdminStorageAuditRow {
            action_label: match action.as_str() {
                "policy_update" => "Обновлена политика маршрутизации",
                "target_upsert" => "Сохранено S3-хранилище",
                "target_toggle" => "Переключена активность S3",
                "target_delete" => "Удалено S3-хранилище",
                "target_test" => "Проверка подключения R/W",
                "sync_run" => "Запущена фоновая синхронизация",
                "backup_run" => "Запущено резервное копирование",
                "retry_failed" => "Повтор сбойных выгрузок",
                _ => "Операция с хранилищем",
            }
            .to_owned(),
            target_title,
            details: details.unwrap_or_default(),
            created_at,
        })
        .collect();

    let active_write_titles: Vec<String> = snap
        .write_targets_for("release")
        .into_iter()
        .map(|(t, _)| t.title.clone())
        .collect();
    let active_backup_titles: Vec<String> = snap
        .targets
        .iter()
        .filter(|t| snap.policy.enabled && snap.policy.backup_mode != "off" && t.enabled && t.role_backup)
        .map(|t| t.title.clone())
        .collect();

    let primary_serve_title = if !snap.policy.enabled || snap.policy.serve_mode == "local_only" {
        "Локальный диск сервера".to_owned()
    } else if let Some(t) = snap.primary_target("release").or_else(|| snap.primary_target("media")) {
        t.title.clone()
    } else {
        "Локальный диск (нет активного S3)".to_owned()
    };

    let (notice, error_msg) = notice_message(&query);

    Ok(HtmlTemplate(AdminStorageTemplate {
        lang,
        notice,
        error_msg,
        encryption_ready,
        allow_private_endpoints: storage_hub::allow_private_endpoints(),
        policy_revision: snap.policy.revision,
        policy_enabled: snap.policy.enabled,
        write_mode: snap.policy.write_mode.clone(),
        write_mode_label: storage_hub::write_mode_label_ru(&snap.policy.write_mode).to_owned(),
        serve_mode: snap.policy.serve_mode.clone(),
        serve_mode_label: storage_hub::serve_mode_label_ru(&snap.policy.serve_mode).to_owned(),
        primary_target_id: snap
            .policy
            .primary_target_id
            .map_or_else(String::new, |id| id.to_string()),
        primary_serve_title,
        active_write_summary: if !snap.policy.enabled || snap.policy.write_mode == "local_only" {
            "Локальный диск".to_owned()
        } else if active_write_titles.is_empty() {
            "Нет подходящего S3 (пишется локально)".to_owned()
        } else {
            active_write_titles.join(" + ")
        },
        backup_mode: snap.policy.backup_mode.clone(),
        backup_mode_label: storage_hub::backup_mode_label_ru(&snap.policy.backup_mode).to_owned(),
        active_backup_summary: if !snap.policy.enabled || snap.policy.backup_mode == "off" {
            "Отключено".to_owned()
        } else if active_backup_titles.is_empty() {
            "Не выбраны бакеты с ролью Backup".to_owned()
        } else {
            active_backup_titles.join(" + ")
        },
        backup_releases: snap.policy.backup_releases,
        backup_media: snap.policy.backup_media,
        backup_db_manifest: snap.policy.backup_db_manifest,
        backup_retention_days: snap.policy.backup_retention_days,
        backup_interval_hours: snap.policy.backup_interval_hours,
        local_cache_evict_after_sync: snap.policy.local_cache_evict_after_sync,
        last_backup_at: last_backup_at.unwrap_or_default(),
        release_files_count,
        media_files_count,
        pending_replicas,
        synced_replicas,
        failed_replicas,
        targets: target_rows,
        backup_runs,
        audit_log,
    })
    .into_response())
}

#[derive(Deserialize)]
pub struct SavePolicyForm {
    pub revision: i64,
    pub enabled: Option<String>,
    pub write_mode: String,
    pub serve_mode: String,
    #[serde(default)]
    pub primary_target_id: String,
    pub backup_mode: String,
    pub backup_releases: Option<String>,
    pub backup_media: Option<String>,
    pub backup_db_manifest: Option<String>,
    pub backup_retention_days: i32,
    pub backup_interval_hours: i32,
    pub local_cache_evict_after_sync: Option<String>,
}

pub async fn save_policy(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<SavePolicyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let enabled = form.enabled.as_deref() == Some("on");
    if !matches!(
        form.write_mode.as_str(),
        "local_only" | "local_plus_primary_s3" | "local_plus_all_write_s3" | "primary_s3_only"
    ) || !matches!(
        form.serve_mode.as_str(),
        "local_only" | "local_first_then_s3" | "s3_proxy" | "s3_redirect"
    ) || !matches!(form.backup_mode.as_str(), "off" | "all_backup_targets")
    {
        return Err(AppError::BadRequest("Некорректный режим хранения или отдачи".into()));
    }
    let retention = form.backup_retention_days.clamp(1, 3650);
    let interval_hours = form.backup_interval_hours.clamp(1, 720);
    let evict_local = form.local_cache_evict_after_sync.as_deref() == Some("on")
        && form.write_mode == "primary_s3_only"
        && enabled;

    let primary_id: Option<Uuid> = if form.primary_target_id.trim().is_empty() {
        None
    } else {
        Some(
            form.primary_target_id
                .trim()
                .parse()
                .map_err(|_| AppError::BadRequest("Некорректный ID основного S3".into()))?,
        )
    };

    if enabled && form.write_mode != "local_only" {
        let has_active_write: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM storage_targets
                WHERE enabled = TRUE AND (role_write = TRUE OR id = $1)
            )",
        )
        .bind(primary_id)
        .fetch_one(&state.db)
        .await?;
        if !has_active_write {
            let msg = url_encode_query(
                "Сначала подключите и включите хотя бы одно S3-хранилище с ролью хранения (или оставьте локальный диск).",
            );
            return Ok(Redirect::to(&format!("/admin/storage?error={msg}")).into_response());
        }
    }

    let mut tx = state.db.begin().await?;
    let res = sqlx::query(
        "UPDATE storage_policy
         SET revision = revision + 1,
             enabled = $2,
             write_mode = $3,
             serve_mode = $4,
             primary_target_id = $5,
             backup_mode = $6,
             backup_releases = $7,
             backup_media = $8,
             backup_db_manifest = $9,
             backup_retention_days = $10,
             backup_interval_hours = $11,
             local_cache_evict_after_sync = $12,
             updated_at = now(),
             updated_by = $13
         WHERE id = 1 AND revision = $1",
    )
    .bind(form.revision)
    .bind(enabled)
    .bind(&form.write_mode)
    .bind(&form.serve_mode)
    .bind(primary_id)
    .bind(&form.backup_mode)
    .bind(form.backup_releases.as_deref() == Some("on"))
    .bind(form.backup_media.as_deref() == Some("on"))
    .bind(form.backup_db_manifest.as_deref() == Some("on"))
    .bind(retention)
    .bind(interval_hours)
    .bind(evict_local)
    .bind(actor.user_id)
    .execute(&mut *tx)
    .await?;

    if res.rows_affected() != 1 {
        return Err(AppError::EditConflict);
    }

    sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, details)
         VALUES ($1, 'policy_update', $2)",
    )
    .bind(actor.user_id)
    .bind(serde_json::json!({
        "enabled": enabled,
        "write_mode": form.write_mode,
        "serve_mode": form.serve_mode,
        "backup_mode": form.backup_mode,
    }))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    invalidate_storage_everywhere(&state).await;
    Ok(Redirect::to("/admin/storage?notice=policy_saved").into_response())
}

#[derive(Deserialize)]
pub struct UpsertTargetForm {
    #[serde(default)]
    pub target_id: String,
    pub slug: String,
    pub title: String,
    pub provider: String,
    pub endpoint_url: String,
    pub region: String,
    pub bucket: String,
    #[serde(default)]
    pub key_prefix: String,
    pub path_style: Option<String>,
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default)]
    pub public_base_url: String,
    #[serde(default = "default_priority")]
    pub priority: i32,
    pub enabled: Option<String>,
    pub role_write: Option<String>,
    pub role_backup: Option<String>,
    pub use_for_releases: Option<String>,
    pub use_for_media: Option<String>,
}

fn default_priority() -> i32 {
    100
}

pub async fn upsert_target(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<UpsertTargetForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    if !matches!(
        form.provider.as_str(),
        "yandex"
            | "selectel"
            | "vk_cloud"
            | "cloud_ru"
            | "timeweb"
            | "beget"
            | "firstvds"
            | "aws"
            | "cloudflare_r2"
            | "minio"
            | "custom"
    ) {
        return Err(AppError::BadRequest("Неизвестный тип S3-провайдера".into()));
    }
    let slug = storage_hub::normalize_slug(&form.slug)?;
    let title: String = form.title.trim().chars().take(80).collect();
    if title.is_empty() || title.chars().any(char::is_control) {
        return Err(AppError::BadRequest("Укажите название S3-хранилища".into()));
    }
    let endpoint_url = storage_hub::normalize_endpoint_url(&form.endpoint_url)?;
    let public_base_url = storage_hub::normalize_public_base_url(&form.public_base_url)?;
    let key_prefix = storage_hub::normalize_prefix(&form.key_prefix)?;

    let region = form.region.trim();
    if region.is_empty() || region.len() > 64 || region.chars().any(char::is_control) {
        return Err(AppError::BadRequest("Укажите корректный регион S3".into()));
    }
    let bucket = form.bucket.trim();
    if bucket.is_empty() || bucket.len() > 128 || bucket.contains(['/', '\\', ' ']) {
        return Err(AppError::BadRequest("Укажите корректное имя бакета S3".into()));
    }
    let access_key_id = form.access_key_id.trim();
    if access_key_id.is_empty()
        || access_key_id.len() > 256
        || access_key_id.chars().any(char::is_control)
    {
        return Err(AppError::BadRequest("Укажите Access Key ID".into()));
    }

    let existing_id: Option<Uuid> = if form.target_id.trim().is_empty() {
        None
    } else {
        Some(
            form.target_id
                .trim()
                .parse()
                .map_err(|_| AppError::BadRequest("Некорректный ID хранилища".into()))?,
        )
    };

    let target_id = existing_id.unwrap_or_else(Uuid::now_v7);
    let plain_secret = form.secret_access_key.trim();

    let cipher = if !plain_secret.is_empty() {
        if !oauth_secret::configured() {
            return Err(AppError::BadRequest(
                "Задайте 32-байтный ключ AUTH_SETTINGS_KEY в .env для шифрования Secret Key S3."
                    .into(),
            ));
        }
        oauth_secret::seal(plain_secret.as_bytes(), &storage_hub::secret_aad(target_id))
            .map_err(|e| AppError::BadRequest(e.to_string()))?
    } else if let Some(eid) = existing_id {
        let prev: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT secret_key_cipher FROM storage_targets WHERE id = $1")
                .bind(eid)
                .fetch_optional(&state.db)
                .await?;
        prev.ok_or(AppError::NotFound)?
    } else {
        return Err(AppError::BadRequest(
            "Укажите Secret Access Key для нового S3-хранилища".into(),
        ));
    };

    let priority = form.priority.clamp(1, 9999);
    let path_style = form.path_style.as_deref() == Some("on");
    let enabled = form.enabled.as_deref() == Some("on");
    let role_write = form.role_write.as_deref() == Some("on");
    let role_backup = form.role_backup.as_deref() == Some("on");
    let use_for_releases = form.use_for_releases.as_deref() == Some("on");
    let use_for_media = form.use_for_media.as_deref() == Some("on");

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO storage_targets
            (id, slug, title, provider, endpoint_url, region, bucket, key_prefix,
             path_style, access_key_id, secret_key_cipher, public_base_url,
             enabled, role_write, role_backup, use_for_releases, use_for_media,
             priority, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
         ON CONFLICT (id) DO UPDATE
           SET slug = excluded.slug,
               title = excluded.title,
               provider = excluded.provider,
               endpoint_url = excluded.endpoint_url,
               region = excluded.region,
               bucket = excluded.bucket,
               key_prefix = excluded.key_prefix,
               path_style = excluded.path_style,
               access_key_id = excluded.access_key_id,
               secret_key_cipher = excluded.secret_key_cipher,
               public_base_url = excluded.public_base_url,
               enabled = excluded.enabled,
               role_write = excluded.role_write,
               role_backup = excluded.role_backup,
               use_for_releases = excluded.use_for_releases,
               use_for_media = excluded.use_for_media,
               priority = excluded.priority,
               updated_at = now(),
               updated_by = excluded.updated_by",
    )
    .bind(target_id)
    .bind(&slug)
    .bind(&title)
    .bind(&form.provider)
    .bind(&endpoint_url)
    .bind(region)
    .bind(bucket)
    .bind(&key_prefix)
    .bind(path_style)
    .bind(access_key_id)
    .bind(&cipher)
    .bind(&public_base_url)
    .bind(enabled)
    .bind(role_write)
    .bind(role_backup)
    .bind(use_for_releases)
    .bind(use_for_media)
    .bind(priority)
    .bind(actor.user_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            AppError::BadRequest("Хранилище с таким символьным кодом уже существует".into())
        }
        _ => AppError::from(e),
    })?;

    sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, target_id, details)
         VALUES ($1, 'target_upsert', $2, $3)",
    )
    .bind(actor.user_id)
    .bind(target_id)
    .bind(serde_json::json!({ "slug": slug, "provider": form.provider, "bucket": bucket }))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    invalidate_storage_everywhere(&state).await;
    Ok(Redirect::to("/admin/storage?notice=target_saved#targets").into_response())
}

pub async fn test_target(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(target_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    match storage_hub::test_target_rw(&state, target_id).await {
        Ok(ms) => {
            let _ = sqlx::query(
                "INSERT INTO storage_audit_log (actor_id, action, target_id, details)
                 VALUES ($1, 'target_test', $2, $3)",
            )
            .bind(actor.user_id)
            .bind(target_id)
            .bind(serde_json::json!({ "ok": true, "latency_ms": ms }))
            .execute(&state.db)
            .await;
            Ok(Redirect::to(&format!("/admin/storage?notice=test_ok&latency={ms}#targets")).into_response())
        }
        Err(err) => {
            let _ = sqlx::query(
                "INSERT INTO storage_audit_log (actor_id, action, target_id, details)
                 VALUES ($1, 'target_test', $2, $3)",
            )
            .bind(actor.user_id)
            .bind(target_id)
            .bind(serde_json::json!({ "ok": false, "error": err }))
            .execute(&state.db)
            .await;
            let q = url_encode_query(&err);
            Ok(Redirect::to(&format!("/admin/storage?error={q}#targets")).into_response())
        }
    }
}

pub async fn toggle_target(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(target_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let mut tx = state.db.begin().await?;
    let next_enabled: Option<bool> = sqlx::query_scalar(
        "UPDATE storage_targets
         SET enabled = NOT enabled, updated_at = now(), updated_by = $2
         WHERE id = $1
         RETURNING enabled",
    )
    .bind(target_id)
    .bind(actor.user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(enabled) = next_enabled else {
        return Err(AppError::NotFound);
    };
    sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, target_id, details)
         VALUES ($1, 'target_toggle', $2, $3)",
    )
    .bind(actor.user_id)
    .bind(target_id)
    .bind(serde_json::json!({ "enabled": enabled }))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    invalidate_storage_everywhere(&state).await;
    Ok(Redirect::to("/admin/storage?notice=target_toggled#targets").into_response())
}

pub async fn delete_target(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(target_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let mut tx = state.db.begin().await?;
    let deleted: Option<String> = sqlx::query_scalar(
        "DELETE FROM storage_targets WHERE id = $1 RETURNING title",
    )
    .bind(target_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(title) = deleted else {
        return Err(AppError::NotFound);
    };
    sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, details)
         VALUES ($1, 'target_delete', $2)",
    )
    .bind(actor.user_id)
    .bind(serde_json::json!({ "deleted_id": target_id, "title": title }))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    invalidate_storage_everywhere(&state).await;
    Ok(Redirect::to("/admin/storage?notice=target_deleted#targets").into_response())
}

pub async fn run_sync(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let queued = storage_hub::backfill_policy_replicas(&state, false)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    let bg_state = state.clone();
    tokio::spawn(async move {
        let _ = storage_hub::process_pending_batch(&bg_state, None, 48).await;
    });
    storage_hub::wake_worker();
    let _ = sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, details)
         VALUES ($1, 'sync_run', $2)",
    )
    .bind(actor.user_id)
    .bind(serde_json::json!({ "queued": queued }))
    .execute(&state.db)
    .await;
    Ok(Redirect::to(&format!("/admin/storage?notice=sync_queued&queued={queued}#operations")).into_response())
}

pub async fn run_backup(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    match storage_hub::run_backup_now(&state, "manual", Some(actor.user_id)).await {
        Ok(run_id) => {
            let _ = sqlx::query(
                "INSERT INTO storage_audit_log (actor_id, action, details)
                 VALUES ($1, 'backup_run', $2)",
            )
            .bind(actor.user_id)
            .bind(serde_json::json!({ "run_id": run_id }))
            .execute(&state.db)
            .await;
            Ok(Redirect::to("/admin/storage?notice=backup_done#backups").into_response())
        }
        Err(err) => {
            let q = url_encode_query(&err.to_string());
            Ok(Redirect::to(&format!("/admin/storage?error={q}#backups")).into_response())
        }
    }
}

pub async fn retry_failed(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let res = sqlx::query(
        "UPDATE storage_object_replicas
         SET state = 'pending', attempts = 0, next_retry_at = now(), last_error = '', updated_at = now()
         WHERE state = 'failed'",
    )
    .execute(&state.db)
    .await?;
    let _ = sqlx::query(
        "INSERT INTO storage_audit_log (actor_id, action, details)
         VALUES ($1, 'retry_failed', $2)",
    )
    .bind(actor.user_id)
    .bind(serde_json::json!({ "count": res.rows_affected() }))
    .execute(&state.db)
    .await;
    storage_hub::wake_worker();
    Ok(Redirect::to("/admin/storage?notice=retried#operations").into_response())
}
