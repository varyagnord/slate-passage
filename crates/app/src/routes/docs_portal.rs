use axum::{
    Router,
    extract::{Extension, Path, State},
    response::{IntoResponse, Redirect},
    routing::get,
};
use miropencart_templates::{DocNavItem, DocsPortalTemplate};
use uuid::Uuid;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

/// Роутер поддомена docs.miropencart.ru
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(docs_index))
        .route("/docs-portal", get(docs_index))
        .route("/{module_slug}", get(module_docs_home))
        .route("/{module_slug}/{page_slug}", get(module_docs_page))
        .with_state(state)
}

pub async fn redirect_to_docs(State(state): State<AppState>) -> Redirect {
    Redirect::temporary(state.config.docs_origin.as_str())
}

async fn docs_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let first: Option<(String,)> = sqlx::query_as(
        "SELECT slug FROM modules WHERE status = 'published' ORDER BY is_featured DESC, created_at ASC LIMIT 1"
    )
    .fetch_optional(&state.db)
    .await?;

    let slug = first
        .map(|r| r.0)
        .unwrap_or_else(|| "strizh-passkeys-oauth".into());
    render_module_doc(&state, lang, &slug, None).await
}

async fn module_docs_home(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module_slug): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    render_module_doc(&state, lang, &module_slug, None).await
}

async fn module_docs_page(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path((module_slug, page_slug)): Path<(String, String)>,
) -> Result<impl IntoResponse, AppError> {
    render_module_doc(&state, lang, &module_slug, Some(page_slug)).await
}

async fn render_module_doc(
    state: &AppState,
    lang: String,
    module_slug: &str,
    page_slug: Option<String>,
) -> Result<HtmlTemplate<DocsPortalTemplate>, AppError> {
    let module_row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, title, current_version FROM modules WHERE slug = $1 AND status = 'published'",
    )
    .bind(module_slug)
    .fetch_optional(&state.db)
    .await?;

    let (module_id, module_title, module_version) = module_row.ok_or(AppError::NotFound)?;

    let pages: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT slug, title, content_html FROM module_docs_pages \
         WHERE module_id = $1 AND is_published = true ORDER BY sort_order ASC",
    )
    .bind(module_id)
    .fetch_all(&state.db)
    .await?;

    let active = match page_slug {
        Some(ref ps) => pages.iter().find(|p| p.0 == *ps).or_else(|| pages.first()),
        None => pages.first(),
    };

    let (active_slug, active_title, active_html) = active.cloned().unwrap_or_else(|| {
        (
            "intro".into(),
            "Документация готовится автором".into(),
            "<p>Автор модуля ещё не добавил разделы документации в личном кабинете.</p>".into(),
        )
    });

    Ok(HtmlTemplate(DocsPortalTemplate {
        lang,
        main_site_url: format!("{}module/{module_slug}", state.config.primary_origin),
        module_slug: module_slug.to_string(),
        module_title,
        module_version,
        active_slug: active_slug.clone(),
        active_title,
        active_html,
        nav_items: pages
            .into_iter()
            .map(|(slug, title, _)| DocNavItem {
                is_active: slug == active_slug,
                slug,
                title,
            })
            .collect(),
    }))
}
