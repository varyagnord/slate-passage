use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use miropencart_templates::{
    BrandTemplate,
    brand::{Brand, LOOKS, MASTER, PRESETS, SavedBrandLogoView},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    visitor::no_store,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{ai_provider, media, ops},
    state::AppState,
};

const DRAFT_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_PENDING_DRAFTS: usize = 24;

struct PendingLogoDraft {
    owner_id: Uuid,
    prompt: String,
    suggested_title: String,
    png_bytes: Vec<u8>,
    created_at: Instant,
}

static PENDING_LOGO_DRAFTS: LazyLock<Mutex<HashMap<Uuid, PendingLogoDraft>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn prune_pending_drafts(store: &mut HashMap<Uuid, PendingLogoDraft>) {
    let now = Instant::now();
    store.retain(|_, item| now.duration_since(item.created_at) < DRAFT_TTL);
    while store.len() >= MAX_PENDING_DRAFTS {
        let Some(oldest_id) = store
            .iter()
            .min_by_key(|(_, item)| item.created_at)
            .map(|(id, _)| *id)
        else {
            break;
        };
        store.remove(&oldest_id);
    }
}

fn suggest_logo_title(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = compact.chars().take(48).collect();
    if compact.chars().count() > 48 {
        out.push('…');
    }
    if out.is_empty() {
        "Праздничный логотип".into()
    } else {
        out
    }
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .map(|ch| if ch == '\n' || ch == '\r' || ch == '\t' { ' ' } else { ch })
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

async fn load_saved_logos(state: &AppState) -> Result<Vec<SavedBrandLogoView>, AppError> {
    let cache_key = format!("brand:saved_logos:v1:{}", state.cache.layout_epoch());
    let cached = state
        .cache
        .get_or_load(
            cache_key,
            |items: &Vec<SavedBrandLogoView>| (128 + items.len() * 256) as u32,
            || async {
                let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(
                    "SELECT id, title, prompt, media_url,
                            to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
                     FROM brand_saved_logos
                     ORDER BY created_at DESC, id DESC
                     LIMIT 48",
                )
                .fetch_all(&state.db)
                .await?;

                let items: Vec<SavedBrandLogoView> = rows
                    .into_iter()
                    .map(|(id, title, prompt, media_url, created_at)| SavedBrandLogoView {
                        id: id.to_string(),
                        title,
                        prompt,
                        media_url,
                        created_at,
                    })
                    .collect();
                Ok(items)
            },
        )
        .await?;
    Ok((*cached).clone())
}

async fn persist_brand_theme(
    state: &AppState,
    theme: &Brand,
    expected_revision: Option<i64>,
) -> Result<i64, AppError> {
    if !theme.valid() {
        return Err(AppError::BadRequest(
            "Проверьте палитру, скругление и даты. Сезоны не должны пересекаться.".into(),
        ));
    }
    let current_rev = if let Some(rev) = expected_revision {
        if !(0..i64::MAX).contains(&rev) {
            return Err(AppError::BadRequest("Некорректная ревизия темы.".into()));
        }
        rev
    } else {
        let (_, layout) = super::presentation::load(state).await?;
        layout.brand_revision
    };
    let next = current_rev + 1;
    let result = sqlx::query(
        "INSERT INTO site_settings (key,value)
         SELECT 'brand_theme',$2 WHERE $1::bigint=0 OR EXISTS (SELECT 1 FROM site_settings WHERE key='brand_theme')
         ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()
         WHERE (site_settings.value->>'revision')::bigint=$1",
    )
    .bind(current_rev)
    .bind(json!({"revision": next, "theme": theme}))
    .execute(&state.db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::EditConflict);
    }
    state.presentation.layout.invalidate();
    state.cache.bump_layout();
    Ok(next)
}

#[derive(Deserialize)]
pub(super) struct Change {
    pub revision: i64,
    pub theme: Brand,
}

#[derive(Deserialize)]
pub(super) struct AiGenerateRequest {
    pub prompt: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Deserialize)]
pub(super) struct AiSaveDraftRequest {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub apply_now: bool,
}

pub(super) async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let ((_, layout), saved_logos, ai_meta) = tokio::try_join!(
        super::presentation::load(&state),
        load_saved_logos(&state),
        async { Ok::<_, AppError>(ai_provider::public_settings(&state).await.ok().flatten()) }
    )?;
    let (ai_ready, ai_image_model) = match ai_meta {
        Some((cfg, has_key)) => (
            has_key,
            if cfg.image_model.trim().is_empty() {
                "gpt-image-1".into()
            } else {
                cfg.image_model
            },
        ),
        None => (false, "gpt-image-1".into()),
    };

    Ok(HtmlTemplate(BrandTemplate {
        lang,
        revision: layout.brand_revision,
        brand: layout.brand.clone(),
        presets: &PRESETS,
        looks: LOOKS,
        master: MASTER.replace("earth-globe-clip", "brand-preview-clip"),
        saved_logos,
        ai_ready,
        ai_image_model,
    }))
}

pub(super) async fn save(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let theme = &change.theme;
    if !(0..i64::MAX).contains(&change.revision) || !theme.valid() {
        return Err(AppError::BadRequest(
            "Проверьте палитру, скругление и даты. Сезоны не должны пересекаться.".into(),
        ));
    }
    if !theme.custom_url.is_empty() {
        let (id, ext) = media::image_location(&theme.custom_url)
            .ok_or_else(|| AppError::BadRequest("Выберите изображение в медиатеке".into()))?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND frame_count=1)",
        )
        .bind(id)
        .bind(ext)
        .fetch_one(&state.db)
        .await?;
        if !exists {
            return Err(AppError::BadRequest(
                "Нужен статичный логотип из медиатеки".into(),
            ));
        }
    }
    let next = match persist_brand_theme(&state, theme, Some(change.revision)).await {
        Ok(rev) => rev,
        Err(AppError::EditConflict) => {
            return Ok((
                StatusCode::CONFLICT,
                "Тему уже изменили. Обновите редактор.",
            )
                .into_response());
        }
        Err(err) => return Err(err),
    };
    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "admin",
        "brand",
        "save_theme",
        "site_settings",
        "brand_theme",
        "Опубликована обновлённая тема и логотип витрины",
        json!({"revision": next, "logo": theme.logo}),
    )
    .await;
    Ok(no_store(Json(json!({"revision": next}))))
}

pub(super) async fn ai_generate(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Json(req): Json<AiGenerateRequest>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let prompt = sanitize_single_line(&req.prompt, 400);
    if prompt.chars().count() < 3 {
        return Err(AppError::BadRequest(
            "Опишите идею праздничного логотипа (минимум 3 символа).".into(),
        ));
    }
    let requested_title = sanitize_single_line(&req.title, 80);
    let suggested_title = if requested_title.is_empty() {
        suggest_logo_title(&prompt)
    } else {
        requested_title
    };

    let provider = ai_provider::Provider::load(&state).await.map_err(|_| {
        AppError::BadRequest(
            "Сначала подключите ключ EasyTokens в разделе «Модели ИИ» (/admin/ai).".into(),
        )
    })?;

    let png_bytes = provider
        .generate_brand_logo(&prompt, None)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "AI brand logo generation failed");
            AppError::BadRequest(
                "Не удалось сгенерировать логотип. Проверьте модель изображений и баланс ключа в «Модели ИИ».".into(),
            )
        })?;

    let png_bytes = media::private_preview(&state, &png_bytes).await?;
    let preview_data_url = format!("data:image/avif;base64,{}", STANDARD.encode(&png_bytes));
    let draft_id = Uuid::now_v7();
    {
        let mut store = PENDING_LOGO_DRAFTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_pending_drafts(&mut store);
        store.insert(
            draft_id,
            PendingLogoDraft {
                owner_id: actor.user_id,
                prompt: prompt.clone(),
                suggested_title: suggested_title.clone(),
                png_bytes,
                created_at: Instant::now(),
            },
        );
    }

    Ok(no_store(Json(json!({
        "draft_id": draft_id,
        "preview_data_url": preview_data_url,
        "suggested_title": suggested_title,
        "prompt": prompt,
    }))))
}

pub(super) async fn ai_discard(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(draft_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let removed = {
        let mut store = PENDING_LOGO_DRAFTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_pending_drafts(&mut store);
        match store.get(&draft_id) {
            Some(entry) if entry.owner_id == actor.user_id => {
                store.remove(&draft_id);
                true
            }
            _ => false,
        }
    };
    Ok(no_store(Json(json!({
        "discarded": true,
        "existed": removed,
    }))))
}

pub(super) async fn ai_save(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(draft_id): Path<Uuid>,
    Json(req): Json<AiSaveDraftRequest>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let draft = {
        let mut store = PENDING_LOGO_DRAFTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_pending_drafts(&mut store);
        match store.get(&draft_id) {
            Some(entry) if entry.owner_id == actor.user_id => store.remove(&draft_id),
            _ => None,
        }
    }
    .ok_or_else(|| {
        AppError::NotFound
    })?;

    let title = {
        let custom = sanitize_single_line(&req.title, 80);
        if custom.is_empty() {
            draft.suggested_title.clone()
        } else {
            custom
        }
    };

    let stored = media::import(&state, Some(actor.user_id), &draft.png_bytes, false)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "Failed to persist generated brand logo into media library");
            AppError::BadRequest("Не удалось сохранить логотип в медиатеку.".into())
        })?;

    let saved_id = Uuid::now_v7();
    let created_at: String = sqlx::query_scalar(
        "INSERT INTO brand_saved_logos (id, title, prompt, media_url, media_id, created_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')",
    )
    .bind(saved_id)
    .bind(&title)
    .bind(&draft.prompt)
    .bind(&stored.url)
    .bind(stored.id)
    .bind(actor.user_id)
    .fetch_one(&state.db)
    .await?;

    let saved_logo = SavedBrandLogoView {
        id: saved_id.to_string(),
        title: title.clone(),
        prompt: draft.prompt.clone(),
        media_url: stored.url.clone(),
        created_at,
    };

    let mut applied = false;
    let mut next_revision: Option<i64> = None;
    let mut updated_theme: Option<Brand> = None;

    if req.apply_now {
        let (_, layout) = super::presentation::load(&state).await?;
        let mut theme = layout.brand.clone();
        theme.logo = "custom".into();
        theme.custom_url = stored.url.clone();
        let rev = persist_brand_theme(&state, &theme, Some(layout.brand_revision)).await?;
        applied = true;
        next_revision = Some(rev);
        updated_theme = Some(theme);
    }

    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "admin",
        "brand",
        if applied { "ai_logo_save_apply" } else { "ai_logo_save" },
        "brand_saved_logos",
        &saved_id.to_string(),
        if applied {
            "Сохранён и установлен на сайте ИИ-логотип"
        } else {
            "Сохранён на будущее ИИ-логотип"
        },
        json!({"title": title, "media_url": stored.url, "applied": applied}),
    )
    .await;

    Ok(no_store(Json(json!({
        "saved_logo": saved_logo,
        "applied": applied,
        "revision": next_revision,
        "theme": updated_theme,
    }))))
}

pub(super) async fn saved_apply(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(logo_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT title, media_url FROM brand_saved_logos WHERE id = $1",
    )
    .bind(logo_id)
    .fetch_optional(&state.db)
    .await?;
    let (title, media_url) = row.ok_or(AppError::NotFound)?;

    let (img_id, ext) = media::image_location(&media_url)
        .ok_or_else(|| AppError::BadRequest("Файл логотипа недоступен в медиатеке.".into()))?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND frame_count=1)",
    )
    .bind(img_id)
    .bind(ext)
    .fetch_one(&state.db)
    .await?;
    if !exists {
        return Err(AppError::BadRequest(
            "Файл этого логотипа уже удалён из медиатеки.".into(),
        ));
    }

    let (_, layout) = super::presentation::load(&state).await?;
    let mut theme = layout.brand.clone();
    theme.logo = "custom".into();
    theme.custom_url = media_url.clone();
    let next_revision = persist_brand_theme(&state, &theme, Some(layout.brand_revision)).await?;

    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "admin",
        "brand",
        "saved_logo_apply",
        "brand_saved_logos",
        &logo_id.to_string(),
        "Установлен сохранённый праздничный логотип на витрине",
        json!({"title": title, "media_url": media_url, "revision": next_revision}),
    )
    .await;

    Ok(no_store(Json(json!({
        "applied": true,
        "title": title,
        "media_url": media_url,
        "revision": next_revision,
        "theme": theme,
    }))))
}

pub(super) async fn saved_delete(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(logo_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let deleted: Option<(String, String)> = sqlx::query_as(
        "DELETE FROM brand_saved_logos WHERE id = $1 RETURNING title, media_url",
    )
    .bind(logo_id)
    .fetch_optional(&state.db)
    .await?;
    let (title, media_url) = deleted.ok_or(AppError::NotFound)?;

    let (_, layout) = super::presentation::load(&state).await?;
    let mut reset_active = false;
    let mut next_revision: Option<i64> = None;
    let mut updated_theme: Option<Brand> = None;

    if layout.brand.logo == "custom" && layout.brand.custom_url == media_url {
        let mut theme = layout.brand.clone();
        theme.logo = "planet".into();
        theme.custom_url.clear();
        let rev = persist_brand_theme(&state, &theme, Some(layout.brand_revision)).await?;
        reset_active = true;
        next_revision = Some(rev);
        updated_theme = Some(theme);
    }

    ops::record_audit(
        &state.db,
        Some(actor.user_id),
        "admin",
        "brand",
        "saved_logo_delete",
        "brand_saved_logos",
        &logo_id.to_string(),
        "Удалён сохранённый праздничный логотип",
        json!({"title": title, "reset_active": reset_active}),
    )
    .await;

    Ok(no_store(Json(json!({
        "deleted": true,
        "id": logo_id,
        "reset_active": reset_active,
        "revision": next_revision,
        "theme": updated_theme,
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_suggest_title_strip_control_chars() {
        assert_eq!(
            sanitize_single_line("  Новый\nгод\t2027\x07  ", 80),
            "Новый год 2027"
        );
        let long = "Очень длинный промпт про праздничный логотип с новогодним колпаком и золотыми снежинками";
        let title = suggest_logo_title(long);
        assert!(title.chars().count() <= 49);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn pending_drafts_are_bounded_and_scoped_by_owner() {
        let mut map = HashMap::new();
        let owner = Uuid::now_v7();
        for i in 0..(MAX_PENDING_DRAFTS + 4) {
            prune_pending_drafts(&mut map);
            map.insert(
                Uuid::now_v7(),
                PendingLogoDraft {
                    owner_id: owner,
                    prompt: format!("prompt {i}"),
                    suggested_title: format!("title {i}"),
                    png_bytes: vec![1, 2, 3],
                    created_at: Instant::now(),
                },
            );
        }
        assert!(map.len() <= MAX_PENDING_DRAFTS);
    }
}
