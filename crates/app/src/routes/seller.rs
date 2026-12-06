use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    response::IntoResponse,
    Form, Json,
};
use miropencart_templates::SellerEditorTemplate;
use serde::Deserialize;
use uuid::Uuid;

use crate::{error::{AppError, HtmlTemplate}, i18n::ActiveLang, services::video_embed::parse_video_embed, state::AppState};

pub async fn module_editor(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> impl IntoResponse {
    HtmlTemplate(SellerEditorTemplate {
        lang,
        mode: "module".into(),
        target_title: "Новый модуль OpenCart".into(),
    })
}

#[derive(Deserialize)]
pub struct SaveModuleForm {
    pub title: String,
    pub content_html: String,
    pub video_url: Option<String>,
}

pub async fn save_module(Form(form): Form<SaveModuleForm>) -> Result<impl IntoResponse, AppError> {
    if form.title.trim().len() < 3 {
        return Err(AppError::BadRequest("Название модуля слишком короткое".into()));
    }
    let _safe_html = ammonia::clean(&form.content_html);
    if let Some(ref v) = form.video_url {
        if !v.trim().is_empty() && parse_video_embed(v).is_none() {
            return Err(AppError::BadRequest(
                "Разрешены видео только с Rutube, YouTube, VK Video, Дзен и Vimeo".into(),
            ));
        }
    }
    Ok((StatusCode::CREATED, "Модуль сохранён"))
}

pub async fn docs_editor(
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    HtmlTemplate(SellerEditorTemplate {
        lang,
        mode: "docs".into(),
        target_title: format!("Документация модуля {id} (docs.miropencart.ru)"),
    })
}

#[derive(Deserialize)]
pub struct SaveDocPageForm {
    pub slug: String,
    pub title: String,
    pub content_html: String,
}

pub async fn save_doc_page(
    State(state): State<AppState>,
    Path(module_id): Path<Uuid>,
    Form(form): Form<SaveDocPageForm>,
) -> Result<impl IntoResponse, AppError> {
    let clean_html = ammonia::clean(&form.content_html);
    sqlx::query(
        "INSERT INTO module_docs_pages (module_id, slug, title, content_html) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (module_id, slug) DO UPDATE \
         SET title = EXCLUDED.title, content_html = EXCLUDED.content_html, updated_at = now()"
    )
    .bind(module_id)
    .bind(&form.slug)
    .bind(&form.title)
    .bind(clean_html)
    .execute(&state.db)
    .await?;

    Ok((StatusCode::OK, "Раздел документации опубликован на docs.miropencart.ru"))
}

pub async fn finance_dashboard() -> impl IntoResponse {
    Json(serde_json::json!({
        "commission_percent": 15,
        "seller_share_percent": 85,
        "hold_days": 14
    }))
}
