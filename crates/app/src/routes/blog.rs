use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    response::IntoResponse,
    Form, Json,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{error::AppError, i18n::ActiveLang, services::ai_service, state::AppState};

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    // Возвращаем перевод на активный язык пользователя или исходный язык статьи
    let posts: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT p.slug, \
         COALESCE(t_req.title, t_src.title), \
         COALESCE(t_req.excerpt, t_src.excerpt), \
         COALESCE(t_req.is_ai_translated, false) \
         FROM blog_posts p \
         JOIN blog_post_translations t_src ON t_src.post_id = p.id AND t_src.lang = p.source_lang \
         LEFT JOIN blog_post_translations t_req ON t_req.post_id = p.id AND t_req.lang = $1 \
         WHERE p.is_published = true ORDER BY p.published_at DESC"
    )
    .bind(&lang)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(posts))
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT COALESCE(t_req.title, t_src.title), COALESCE(t_req.content_html, t_src.content_html) \
         FROM blog_posts p \
         JOIN blog_post_translations t_src ON t_src.post_id = p.id AND t_src.lang = p.source_lang \
         LEFT JOIN blog_post_translations t_req ON t_req.post_id = p.id AND t_req.lang = $2 \
         WHERE p.slug = $1"
    )
    .bind(&slug)
    .bind(&lang)
    .fetch_optional(&state.db)
    .await?;

    let (title, html) = row.ok_or(AppError::NotFound)?;
    Ok(Json(serde_json::json!({ "lang": lang, "title": title, "content_html": html })))
}

#[derive(Deserialize)]
pub struct PublishBlogForm {
    pub slug: String,
    pub source_lang: String,
    pub title: String,
    pub excerpt: String,
    pub content_html: String,
}

/// Публикация статьи на любом языке -> автоматический запуск ИИ-перевода на все 12 языков
pub async fn publish_post(
    State(state): State<AppState>,
    Form(form): Form<PublishBlogForm>,
) -> Result<impl IntoResponse, AppError> {
    let clean_html = ammonia::clean(&form.content_html);
    let author_id: (Uuid,) = sqlx::query_as("SELECT id FROM users WHERE role_code = 'superadmin' LIMIT 1")
        .fetch_one(&state.db)
        .await?;

    let post_id: (Uuid,) = sqlx::query_as(
        "INSERT INTO blog_posts (author_id, slug, source_lang) VALUES ($1, $2, $3) RETURNING id"
    )
    .bind(author_id.0)
    .bind(&form.slug)
    .bind(&form.source_lang)
    .fetch_one(&state.db)
    .await?;

    sqlx::query(
        "INSERT INTO blog_post_translations (post_id, lang, title, excerpt, content_html, is_ai_translated) \
         VALUES ($1, $2, $3, $4, $5, false)"
    )
    .bind(post_id.0)
    .bind(&form.source_lang)
    .bind(&form.title)
    .bind(&form.excerpt)
    .bind(clean_html)
    .execute(&state.db)
    .await?;

    ai_service::enqueue_blog_translations(&state, post_id.0, &form.source_lang).await?;
    Ok((StatusCode::CREATED, "Статья опубликована и поставлена на автоперевод на все 12 языков"))
}
