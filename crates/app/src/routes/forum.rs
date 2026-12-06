use axum::{extract::{Extension, Path, State}, response::IntoResponse, Json};
use miropencart_templates::{ForumCategoryView, ForumTemplate};

use crate::{error::{AppError, HtmlTemplate}, i18n::ActiveLang, state::AppState};

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let cats: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT slug, title, description FROM forum_categories ORDER BY sort_order ASC"
    )
    .fetch_all(&state.db)
    .await?;

    Ok(HtmlTemplate(ForumTemplate {
        lang,
        categories: cats
            .into_iter()
            .map(|(slug, title, description)| ForumCategoryView { slug, title, description })
            .collect(),
    }))
}

pub async fn category(
    State(state): State<AppState>,
    Path(category_slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let topics: Vec<(String, String, i32)> = sqlx::query_as(
        "SELECT t.slug, t.title, t.replies_count FROM forum_topics t \
         JOIN forum_categories c ON c.id = t.category_id \
         WHERE c.slug = $1 ORDER BY t.is_pinned DESC, t.last_post_at DESC"
    )
    .bind(category_slug)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(topics))
}
