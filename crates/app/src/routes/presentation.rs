use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Extension, State},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    PresentationTemplate,
    site::{GROUPS, SiteItem, SiteLayout},
};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

const KEY: &str = "presentation";
type Settings = (i64, Arc<SiteLayout>);
pub type Cache = Mutex<Option<(Instant, Settings)>>;

tokio::task_local! { pub static CURRENT: Arc<SiteLayout>; }

fn defaults(placement: Option<String>) -> SiteLayout {
    let mut layout = SiteLayout::default();
    if placement.as_deref() == Some("top")
        && let Some(chat) = layout.groups[0].items.pop()
    {
        layout.groups[0].items.insert(1, chat);
    }
    layout
}

pub async fn load(state: &AppState) -> Result<Settings, AppError> {
    let mut cache = state.presentation.lock().await;
    if let Some((at, settings)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(3)
    {
        return Ok(settings.clone());
    }
    #[derive(Deserialize)]
    struct Stored {
        revision: i64,
        layout: SiteLayout,
    }
    let stored: Option<sqlx::types::Json<Stored>> =
        sqlx::query_scalar("SELECT value FROM site_settings WHERE key=$1")
            .bind(KEY)
            .fetch_optional(&state.db)
            .await?;
    let (revision, mut layout) = if let Some(sqlx::types::Json(stored)) = stored {
        let mut layout = stored.layout;
        let default = SiteLayout::default();
        for item in default.menu {
            if !layout.menu.iter().any(|existing| existing.id==item.id) { layout.menu.push(item); }
        }
        for item in default.pages {
            if !layout.pages.iter().any(|existing| existing.id==item.id) { layout.pages.push(item); }
        }
        (stored.revision, layout)
    } else {
        let placement = sqlx::query_scalar(
            "SELECT value->>'position' FROM site_settings WHERE key='community_chat_display'",
        )
        .fetch_optional(&state.db)
        .await?
        .flatten();
        (0, defaults(placement))
    };
    layout.catalog_sections = super::categories::navigation(state).await?;
    if !layout.catalog_sections.is_empty() {
        let translations: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT lang,substr(path,10),title FROM public_locale_ready WHERE NOT on_docs AND path LIKE '/catalog/%'",
        ).fetch_all(&state.db).await?;
        for (lang, slug, label) in translations {
            layout.catalog_translations.entry(lang).or_default().insert(slug,label);
        }
    }
    let settings = (revision, Arc::new(layout));
    *cache = Some((Instant::now(), settings.clone()));
    Ok(settings)
}

pub async fn route(
    state: &AppState,
    on_docs: bool,
    path: &str,
) -> Result<Arc<SiteLayout>, AppError> {
    let (_, layout) = load(state).await?;
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let page = if on_docs || first == "docs-portal" {
        "docs"
    } else {
        first
    };
    if !layout.page(page)
        || (path.starts_with("/module/")
            && (path.ends_with("/reviews") || path.ends_with("/reply"))
            && !layout.block("module", "reviews"))
    {
        return Err(AppError::NotFound);
    }
    Ok(layout)
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let (revision, layout) = load(&state).await?;
    Ok(HtmlTemplate(PresentationTemplate {
        lang,
        revision,
        layout: (*layout).clone(),
        groups: GROUPS,
    }))
}

#[derive(Deserialize)]
pub struct Change {
    revision: i64,
    layout: SiteLayout,
}

fn valid_items(items: &[SiteItem], expected: &[SiteItem], custom_labels: bool) -> bool {
    items.len() == expected.len()
        && items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<HashSet<_>>()
            .len()
            == expected.len()
        && items.iter().all(|item| {
            expected.iter().any(|old| {
                old.id == item.id
                    && if custom_labels {
                        !item.label.trim().is_empty()
                            && item.label.chars().count() <= 45
                            && !item.label.chars().any(char::is_control)
                    } else {
                        item.label == old.label
                    }
            })
        })
}

fn valid(layout: &SiteLayout) -> bool {
    let expected = SiteLayout::default();
    valid_items(&layout.menu, &expected.menu, true)
        && valid_items(&layout.pages, &expected.pages, false)
        && layout.groups.len() == expected.groups.len()
        && expected.groups.iter().all(|group| {
            layout
                .groups
                .iter()
                .find(|item| item.id == group.id)
                .is_some_and(|item| {
                    valid_items(&item.items, &group.items, false)
                        && GROUPS
                            .iter()
                            .find(|entry| entry.0 == group.id)
                            .is_some_and(|entry| {
                                entry.2.iter().all(|&(id, _, required)| {
                                    !required
                                        || item
                                            .items
                                            .iter()
                                            .any(|block| block.id == id && block.enabled)
                                })
                            })
                })
        })
}

async fn save_layout(
    state: &AppState,
    revision: i64,
    layout: SiteLayout,
) -> Result<Response, AppError> {
    if !valid(&layout) || !(0..i64::MAX).contains(&revision) {
        return Err(AppError::BadRequest(
            "Проверьте состав блоков и подписи меню".into(),
        ));
    }
    let updated = sqlx::query(
        "INSERT INTO site_settings (key,value)
         SELECT $1::text,$3::jsonb WHERE $2::bigint = 0 OR EXISTS (SELECT 1 FROM site_settings WHERE key=$1)
         ON CONFLICT (key) DO UPDATE SET value=excluded.value,updated_at=now()
         WHERE (site_settings.value->>'revision')::bigint=$2"
    ).bind(KEY).bind(revision).bind(serde_json::json!({"revision":revision + 1,"layout":layout}))
        .execute(&state.db).await?.rows_affected();
    if updated == 0 {
        return Ok((
            axum::http::StatusCode::CONFLICT,
            "Настройки уже изменились. Обновите страницу.",
        )
            .into_response());
    }
    *state.presentation.lock().await = None;
    Ok(Redirect::to("/admin/presentation").into_response())
}

pub async fn save(
    State(state): State<AppState>,
    Json(change): Json<Change>,
) -> Result<Response, AppError> {
    save_layout(&state, change.revision, change.layout).await
}

pub async fn reset(
    State(state): State<AppState>,
    axum::Form(form): axum::Form<ResetForm>,
) -> Result<Response, AppError> {
    save_layout(&state, form.revision, SiteLayout::default()).await
}

#[derive(Deserialize)]
pub struct ResetForm {
    revision: i64,
}

pub async fn persist_initial(state: &AppState) -> Result<(), AppError> {
    let (revision, layout) = load(state).await?;
    if revision == 0 {
        sqlx::query(
            "INSERT INTO site_settings (key,value) VALUES ($1,$2) ON CONFLICT (key) DO NOTHING",
        )
        .bind(KEY)
        .bind(serde_json::json!({"revision":1,"layout":&*layout}))
        .execute(&state.db)
        .await?;
        *state.presentation.lock().await = None;
    }
    Ok(())
}
