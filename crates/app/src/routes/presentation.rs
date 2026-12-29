use std::{
    collections::HashSet,
    future::Future,
    sync::{Arc, Mutex},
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

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

const KEY: &str = "presentation";
type Settings = (i64, Arc<SiteLayout>);
const CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Cache {
    pub layout: Snapshot<Settings>,
    pub advisor: Snapshot<Arc<AdvisorFilters>>,
}

struct Cached<T> {
    generation: u64,
    value: Option<(Instant, T)>,
}

pub struct Snapshot<T> {
    cached: Mutex<Cached<T>>,
    refresh: tokio::sync::Mutex<()>,
}

impl<T> Default for Snapshot<T> {
    fn default() -> Self {
        Self {
            cached: Mutex::new(Cached { generation: 0, value: None }),
            refresh: tokio::sync::Mutex::new(()),
        }
    }
}

impl<T: Clone> Snapshot<T> {
    fn fresh(cached: &Cached<T>) -> Option<T> {
        cached.value.as_ref().filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, value)| value.clone())
    }

    async fn get<E, F: Future<Output = Result<T, E>>>(&self, load: impl Fn() -> F) -> Result<T, E> {
        if let Some(value) = Self::fresh(&self.cached.lock().unwrap_or_else(|err| err.into_inner())) {
            return Ok(value);
        }
        let _refresh = self.refresh.lock().await;
        loop {
            let generation = {
                let cached = self.cached.lock().unwrap_or_else(|err| err.into_inner());
                if let Some(value) = Self::fresh(&cached) {
                    return Ok(value);
                }
                cached.generation
            };
            let value = load().await?;
            let mut cached = self.cached.lock().unwrap_or_else(|err| err.into_inner());
            if cached.generation == generation {
                cached.value = Some((Instant::now(), value.clone()));
                return Ok(value);
            }
        }
    }

    pub fn invalidate(&self) {
        let mut cached = self.cached.lock().unwrap_or_else(|err| err.into_inner());
        cached.generation = cached.generation.wrapping_add(1);
        cached.value = None;
    }
}

pub struct AdvisorFilters {
    pub builds: Vec<(String, String)>,
    pub php: Vec<String>,
}

pub async fn advisor_filters(state: &AppState) -> Result<Arc<AdvisorFilters>, AppError> {
    state.presentation.advisor.get(|| async {
        let (builds, php): (sqlx::types::Json<Vec<(String, String)>>, Vec<String>) = sqlx::query_as(
            "SELECT coalesce((
                SELECT jsonb_agg(jsonb_build_array(c.code,c.label) ORDER BY c.sort_order,c.code)
                FROM cms_builds c WHERE EXISTS (
                    SELECT 1 FROM modules m WHERE m.status='published' AND c.code=ANY(m.compatible_builds)
                )
             ), '[]'::jsonb), ARRAY(
                SELECT DISTINCT unnest(m.compatible_php) AS v
                FROM modules m WHERE m.status='published' ORDER BY v
             )"
        ).fetch_one(&state.db).await?;
        Ok(Arc::new(AdvisorFilters { builds: builds.0, php }))
    }).await
}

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
    state.presentation.layout.get(|| load_layout(state)).await
}

async fn load_layout(state: &AppState) -> Result<Settings, AppError> {
    #[derive(Deserialize)]
    struct Stored {
        revision: i64,
        layout: SiteLayout,
    }
    let (stored, brand, day): (
        Option<sqlx::types::Json<Stored>>,
        Option<sqlx::types::Json<super::brand::Change>>,
        String,
    ) = sqlx::query_as("SELECT (SELECT value FROM site_settings WHERE key=$1),
        (SELECT value FROM site_settings WHERE key='brand_theme'),
        to_char(CURRENT_TIMESTAMP AT TIME ZONE 'Europe/Moscow','MM-DD')")
        .bind(KEY).fetch_one(&state.db).await?;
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
    if let Some(sqlx::types::Json(brand)) = brand {
        layout.brand = brand.theme;
        layout.brand_revision = brand.revision;
    }
    layout.calendar_day = day;
    let nav_fut = super::categories::navigation(state);
    let nav_menu_fut = super::categories::navigation_menu(state);
    let catalog_tr_fut = async {
        sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT x.lang,c.slug,coalesce(t.title,x.label),coalesce(t.summary,'')
               FROM categories c CROSS JOIN LATERAL jsonb_each_text(c.translations) AS x(lang,label)
               LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/catalog/'||c.slug AND t.lang=x.lang
              WHERE c.published
              UNION ALL
             SELECT t.lang,c.slug,t.title,coalesce(t.summary,'')
               FROM public_locale_ready t JOIN categories c ON t.path='/catalog/'||c.slug
              WHERE NOT t.on_docs AND c.published AND NOT coalesce(c.translations ? t.lang,false)",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let menu_tr_fut = async {
        if revision == 0 {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT lang,substr(path,8),title FROM public_locale_supplement_ready WHERE NOT on_docs AND path LIKE '/#menu/%'",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let banners_fut = async {
        sqlx::query_as::<_, (uuid::Uuid, String, String, String, String, String, String, String, bool)>(
            "SELECT id, code, title, body, cta_label, cta_href, severity, audience, dismissible
             FROM site_announcements
             WHERE active = TRUE
               AND channel_banner = TRUE
               AND starts_at <= now()
               AND (ends_at IS NULL OR ends_at > now())
             ORDER BY priority ASC, created_at DESC
             LIMIT 3",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let push_flags_fut = async {
        sqlx::query_as::<_, (bool, bool)>(
            "SELECT pwa_install_prompt, web_push_enabled FROM site_push_settings WHERE id = 1",
        )
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)
    };
    let (sections, catalog_menu, catalog_translations, menu_translations, banners, push_flags) =
        tokio::try_join!(nav_fut, nav_menu_fut, catalog_tr_fut, menu_tr_fut, banners_fut, push_flags_fut)?;
    layout.catalog_sections = sections;
    layout.catalog_menu = catalog_menu;
    if !layout.catalog_sections.is_empty() {
        for (lang, slug, label, summary) in catalog_translations {
            layout.catalog_summaries.entry(lang.clone()).or_default().insert(slug.clone(), summary);
            layout.catalog_translations.entry(lang).or_default().insert(slug, label);
        }
    }
    for (lang, id, label) in menu_translations {
        layout.menu_translations.entry(lang).or_default().insert(id, label);
    }
    layout.active_banners = banners
        .into_iter()
        .map(|(id, code, title, body, cta_label, cta_href, severity, audience, dismissible)| {
            miropencart_templates::site::SiteAnnouncementBanner {
                id: id.to_string(),
                code,
                title,
                body,
                cta_label,
                cta_href,
                severity,
                audience,
                dismissible,
            }
        })
        .collect();
    if let Some((pwa_on, push_on)) = push_flags {
        layout.pwa_install_prompt = pwa_on;
        layout.web_push_enabled = push_on;
    }
    Ok((revision, Arc::new(layout)))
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
    state.presentation.layout.invalidate();
    state.cache.bump_layout();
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
        state.presentation.layout.invalidate();
        state.cache.bump_layout();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{convert::Infallible, sync::atomic::{AtomicUsize, Ordering}};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn invalidation_discards_a_refresh_already_in_progress() {
        let snapshot = Snapshot::default();
        let calls = AtomicUsize::new(0);
        let started = Notify::new();
        let finish = Notify::new();
        let reload = || async {
            let call = calls.fetch_add(1, Ordering::Relaxed);
            if call == 0 {
                started.notify_one();
                finish.notified().await;
            }
            Ok::<_, Infallible>(call)
        };

        let (first, second) = tokio::join!(snapshot.get(reload), async {
            started.notified().await;
            snapshot.invalidate();
            finish.notify_one();
            snapshot.get(reload).await
        });

        assert_eq!(first, Ok(1));
        assert_eq!(second, Ok(1));
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}
