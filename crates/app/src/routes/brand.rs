use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use miropencart_templates::{
    BrandTemplate,
    brand::{Brand, LOOKS, MASTER, PRESETS},
};
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::media,
    state::AppState,
};

#[derive(Deserialize)]
pub(super) struct Change {
    pub revision: i64,
    pub theme: Brand,
}

pub(super) async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let (_, layout) = super::presentation::load(&state).await?;
    Ok(HtmlTemplate(BrandTemplate {
        lang,
        revision: layout.brand_revision,
        brand: layout.brand.clone(),
        presets: &PRESETS,
        looks: LOOKS,
        master: MASTER.replace("earth-globe-clip", "brand-preview-clip"),
    }))
}
pub(super) async fn save(
    State(state): State<AppState>,
    Json(change): Json<Change>,
) -> Result<Response, AppError> {
    let theme = &change.theme;
    if !(0..i64::MAX).contains(&change.revision) || !theme.valid() {
        return Err(AppError::BadRequest(
            "Проверьте палитру, скругление и даты. Сезоны не должны пересекаться.".into(),
        ));
    }
    if !theme.custom_url.is_empty() {
        let (id, ext) = media::image_location(&theme.custom_url)
            .ok_or_else(|| AppError::BadRequest("Выберите изображение в медиатеке".into()))?;
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media_images WHERE id=$1 AND extension=$2 AND frame_count=1)").bind(id).bind(ext).fetch_one(&state.db).await?;
        if !exists {
            return Err(AppError::BadRequest(
                "Нужен статичный логотип из медиатеки".into(),
            ));
        }
    }
    let next = change.revision + 1;
    let result=sqlx::query("INSERT INTO site_settings (key,value)
        SELECT 'brand_theme',$2 WHERE $1::bigint=0 OR EXISTS (SELECT 1 FROM site_settings WHERE key='brand_theme')
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()
        WHERE (site_settings.value->>'revision')::bigint=$1")
        .bind(change.revision).bind(serde_json::json!({"revision":next,"theme":theme})).execute(&state.db).await?;
    if result.rows_affected() == 0 {
        return Ok((
            StatusCode::CONFLICT,
            "Тему уже изменили. Обновите редактор.",
        )
            .into_response());
    }
    state.presentation.layout.invalidate();
    state.cache.bump_layout();
    Ok(Json(serde_json::json!({"revision":next})).into_response())
}
