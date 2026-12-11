use axum::{
    Router,
    extract::{DefaultBodyLimit, Extension, Path, Query, RawQuery, Request, State},
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::{ IntoResponse, Redirect, Response},
    routing::{get,post},
};
use miropencart_templates::{DocDirectoryItem, DocNavItem, DocsIndexTemplate, DocsPortalTemplate};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

/// Роутер поддомена docs.miropencart.ru
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/promotion/config", get(super::promotion::config))
        .route("/api/v1/promotion/choice", post(super::promotion::choice).layer(axum::extract::DefaultBodyLimit::max(2048)))
        .route("/api/v1/promotion/attribution", post(super::promotion::capture).layer(axum::extract::DefaultBodyLimit::max(2048)))
        .route("/api/v1/catalog/suggestions", get(super::search::suggest))
        .route("/api/v1/search/suggestions", get(super::search::suggest_all))
        .route("/", get(docs_index))
        .route("/indexnow-key.txt", get(crate::i18n::indexnow_key))
        .route("/sitemap.xml", get(|State(state), headers| crate::i18n::sitemap(state, true, headers)))
        .route("/robots.txt", get(|State(state)| async { crate::i18n::robots(state, true) }))
        .route("/docs-portal", get(docs_index))
        .route("/{module_slug}", get(module_docs_home))
        .route("/{module_slug}/{page_slug}", get(module_docs_page))
        .route("/{module_slug}/_assistant/ask", post(super::docs_help::ask)
            .layer(DefaultBodyLimit::max(super::docs_help::MAX_RECORDING_BYTES)))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            redirect_legacy_marketplace_links,
        ))
        .layer(crate::delivery::public_compression())
        .with_state(state)
}

pub async fn redirect_to_docs(State(state): State<AppState>, Extension(ActiveLang(lang)): Extension<ActiveLang>,
    RawQuery(query): RawQuery) -> Redirect {
    let mut target = state.config.docs_origin.clone();
    target.set_path(&miropencart_templates::locale::path(&lang, "/"));
    target.set_query(query.as_deref());
    Redirect::temporary(target.as_str())
}

// Раньше общая навигация открывала эти адреса на хосте документации.
async fn redirect_legacy_marketplace_links(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let target = match (request.method(), request.uri().path()) {
        (
            &Method::GET | &Method::HEAD,
            "/catalog"
            | "/forum"
            | "/authors"
            | "/blog"
            | "/news"
            | "/contact-admin"
            | "/admin"
            | "/auth/login"
            | "/legal/offer"
            | "/legal/refund-policy"
            | "/legal/privacy",
        ) => {
            let origin = state.config.primary_origin.as_str().trim_end_matches('/');
            request
                .uri()
                .path_and_query()
                .map(|path| format!("{origin}{path}"))
        }
        _ => None,
    };
    let response = next.run(request).await;
    if let Some(target) = target
        && response.status() == StatusCode::NOT_FOUND
    {
        return Redirect::temporary(&target).into_response();
    }
    response
}

#[derive(Deserialize)]
struct DirectoryQuery {
    preset: Option<String>,
    #[serde(default)]
    q: String,
    #[serde(default)]
    build: String,
    #[serde(default)]
    page: u32,
}

async fn docs_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(input): Query<DirectoryQuery>,
) -> Result<impl IntoResponse, AppError> {
    const PAGE_SIZE: usize = 24;
    let query: String = input.q.trim().chars().take(120).collect();
    let page = input.page.clamp(1, 1000);
    let builds: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT b.build, coalesce(c.label, b.build) AS label
         FROM modules m CROSS JOIN LATERAL unnest(m.compatible_builds) b(build)
         LEFT JOIN cms_builds c ON c.code=b.build
         WHERE m.status='published' AND EXISTS (
           SELECT 1 FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published)
         ORDER BY label, b.build"
    ).fetch_all(&state.db).await?;
    let rows = sqlx::query_as::<_, (String, String, Vec<String>, i64, Vec<String>, Vec<String>, String)>(
        "WITH search AS (SELECT websearch_to_tsquery('russian',$1) AS russian,websearch_to_tsquery('simple',$1) AS simple),
         hits AS MATERIALIZED (
           SELECT d.module_id,d.title,d.slug,d.sort_order,
                  ts_rank_cd(to_tsvector('russian',d.title||' '||d.content_html),s.russian)
                  + CASE WHEN strpos(lower(d.title),lower($1))>0 THEN 1 ELSE 0 END AS rank
           FROM module_docs_pages d CROSS JOIN search s
           WHERE $6='ru' AND $1<>'' AND d.is_published
             AND to_tsvector('russian',d.title||' '||d.content_html) @@ s.russian
           UNION ALL
           SELECT d.module_id,d.title,d.slug,d.sort_order,1::real
           FROM module_docs_pages d CROSS JOIN search s
           WHERE $6='ru' AND $1<>'' AND d.is_published AND strpos(lower(d.title),lower($1))>0
             AND NOT (to_tsvector('russian',d.title||' '||d.content_html) @@ s.russian)
           UNION ALL
           SELECT d.module_id,t.title,d.slug,d.sort_order,
                  ts_rank_cd(to_tsvector('simple',t.title||' '||t.body_html),s.simple)
                  + CASE WHEN strpos(lower(t.title),lower($1))>0 THEN 1 ELSE 0 END AS rank
           FROM module_docs_pages d JOIN modules m ON m.id=d.module_id
           JOIN public_locale_ready t ON t.on_docs AND t.path='/'||m.slug||'/'||d.slug AND t.lang=$6
           CROSS JOIN search s
           WHERE $6<>'ru' AND $1<>'' AND d.is_published AND m.status='published'
             AND (strpos(lower(t.title),lower($1))>0 OR to_tsvector('simple',t.title||' '||t.body_html) @@ s.simple)
         ),
         ranked_hits AS (
           SELECT *,row_number() OVER (PARTITION BY module_id ORDER BY rank DESC,sort_order,slug) AS position FROM hits
         ),
         grouped_hits AS (
           SELECT module_id,array_agg(title ORDER BY position) AS titles,array_agg(slug ORDER BY position) AS slugs
           FROM ranked_hits WHERE position<=3 GROUP BY module_id
         ),
         documented AS (
           SELECT m.id, m.slug, coalesce(t.title,m.title) AS title, m.compatible_builds, count(d.id) AS sections
           FROM modules m JOIN module_docs_pages d ON d.module_id=m.id AND d.is_published
           LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$6
           LEFT JOIN public_locale_ready dt ON dt.on_docs AND dt.path='/'||m.slug||'/'||d.slug AND dt.lang=$6
           WHERE m.status='published' AND ($6='ru' OR dt.lang IS NOT NULL)
             AND ($2='' OR $2=ANY(m.compatible_builds))
             AND catalog_search_preset(m.compatible_builds,m.is_free,$5)
           GROUP BY m.id,t.title
         )
         SELECT m.slug,m.title,ARRAY(
                  SELECT coalesce(c.label,b.code) FROM unnest(m.compatible_builds)
                  WITH ORDINALITY AS b(code,position) LEFT JOIN cms_builds c ON c.code=b.code
                  ORDER BY b.position
                ),m.sections,
                coalesce(h.titles, ARRAY[]::text[]),coalesce(h.slugs, ARRAY[]::text[]),first_docs_chapter(m.id,m.slug,$6)
         FROM documented m LEFT JOIN grouped_hits h ON h.module_id=m.id
         WHERE $1='' OR strpos(lower(m.title),lower($1))>0 OR h.slugs IS NOT NULL
         ORDER BY CASE WHEN $1<>'' AND strpos(lower(m.title),lower($1))>0 THEN 0 ELSE 1 END,
                  lower(m.title),m.slug
         LIMIT $3 OFFSET $4"
    )
    .bind(&query).bind(&input.build).bind((PAGE_SIZE + 1) as i64)
    .bind(i64::from(page - 1) * PAGE_SIZE as i64).bind(super::search::preset(&input.preset)).bind(&lang).fetch_all(&state.db).await?;
    let next = (rows.len() > PAGE_SIZE && page < 1000).then_some(page + 1);
    let modules = rows.into_iter().take(PAGE_SIZE).map(
        |(slug,title,builds,sections,matching_titles,matching_slugs,chapter)| DocDirectoryItem {
            slug,title,builds,sections,chapter,matching: matching_slugs.into_iter().zip(matching_titles).collect(),
        },
    ).collect();
    let marketplace = state.config.primary_origin.as_str().trim_end_matches('/').to_owned();
    HtmlTemplate(DocsIndexTemplate {
        lang, query, selected_build: input.build, preset: super::search::preset(&input.preset).unwrap_or_default().into(), builds, modules,
        previous: (page > 1).then_some(page - 1), next,
    }).render_with_values(&("marketplace_origin", &marketplace as &dyn std::any::Any))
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
) -> Result<Response, AppError> {
    let module_row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT m.id,coalesce(t.title,m.title),m.current_version FROM modules m
         LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$2
         WHERE m.slug=$1 AND (m.status='published' OR (m.status='archived' AND m.public_archive))",
    )
    .bind(module_slug)
    .bind(&lang)
    .fetch_optional(&state.db)
    .await?;

    let Some((module_id, module_title, module_version)) = module_row else {
        let old = page_slug.as_ref().map_or_else(|| format!("/{module_slug}"), |p|format!("/{module_slug}/{p}"));
        return crate::recovery::historical(state,true,&old,&lang).await;
    };

    let pages: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT d.slug,coalesce(t.title,d.title),coalesce(t.body_html,d.content_html), t.lang IS NOT NULL
         FROM module_docs_pages d LEFT JOIN public_locale_ready t
           ON t.on_docs AND t.path='/'||$3||'/'||d.slug AND t.lang=$2
         WHERE d.module_id=$1 AND d.is_published ORDER BY d.sort_order,d.slug",
    )
    .bind(module_id).bind(&lang).bind(module_slug)
    .fetch_all(&state.db)
    .await?;

    if page_slug.is_none()
        && let Some((slug, _, _, _)) = pages.iter().find(|p| p.3).or_else(|| pages.first())
    {
        return Ok(Redirect::temporary(&miropencart_templates::locale::path(&lang,&format!("/{module_slug}/{slug}"))).into_response());
    }

    let active = match page_slug {
        Some(ref ps) => pages.iter().find(|p| p.0 == *ps),
        None => pages.first(),
    };
    if page_slug.is_some() && active.is_none() {
        let old = format!("/{module_slug}/{}",page_slug.as_deref().unwrap_or_default());
        let mut response = match crate::recovery::historical(state,true,&old,&lang).await {
            Err(AppError::NotFound) => StatusCode::NOT_FOUND.into_response(), other => return other,
        };
        let links = pages.iter().filter(|p|lang=="ru" || p.3).take(4).map(|p| miropencart_templates::recovery::Link {
            url: miropencart_templates::locale::path(&lang,&format!("/{module_slug}/{}",p.0)), label:p.1.clone()
        }).collect();
        response.extensions_mut().insert(crate::recovery::Nearby(links));
        return Ok(response);
    }

    let (active_slug, active_title, active_html, translated) = active.cloned().unwrap_or_else(|| {
        (
            "intro".into(),
            "Документация готовится автором".into(),
            "<p>Автор модуля ещё не добавил разделы документации в личном кабинете.</p>".into(),
            false,
        )
    });

    let marketplace_origin = state
        .config
        .primary_origin
        .as_str()
        .trim_end_matches('/')
        .to_owned();
    let assistant = crate::services::ai_provider::stored(state).await?;
    let (docs_ai,docs_voice,docs_voice_dictation) = assistant.map(|(config,key)| {
        (key.is_some() && config.0.docs,key.is_some() && config.0.docs && config.0.docs_voice,
         config.0.docs_voice_mode == crate::services::ai_provider::DocsVoiceMode::Dictate)
    }).unwrap_or_default();
    let sanitized = if translated { ammonia::clean(&active_html) } else { active_html };
    let (active_html, toc_items) = crate::services::docs_markup::prepare_doc_headings(&sanitized);

    HtmlTemplate(DocsPortalTemplate {
        docs_ai,
        docs_voice,
        docs_voice_dictation,
        main_site_url: format!("{}{}", state.config.primary_origin.as_str().trim_end_matches('/'), miropencart_templates::locale::path(&lang,&format!("/module/{module_slug}"))),
        lang,
        module_slug: module_slug.to_string(),
        module_docs_path: pages.iter().find(|p|p.3).or_else(||pages.first()).map_or_else(||format!("/{module_slug}"),|p|format!("/{module_slug}/{}",p.0)),
        module_index: page_slug.is_none(),
        module_title,
        module_version,
        active_slug: active_slug.clone(),
        active_title,
        snippet: crate::services::docs_markup::snippet(&active_html),
        active_html,
        toc_items,
        nav_items: pages
            .into_iter()
            .map(|(slug, title, _, _)| DocNavItem {
                is_active: slug == active_slug,
                slug,
                title,
            })
            .collect(),
    })
    .render_with_values(&(
        "marketplace_origin",
        &marketplace_origin as &dyn std::any::Any,
    )).map(IntoResponse::into_response)
}
