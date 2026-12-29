use axum::{
    extract::{Extension, Query, State},
    http::{HeaderValue, header},
    response::IntoResponse,
};
use serde::Serialize;

use super::catalog::CatalogQuery;
use crate::{error::AppError, i18n::ActiveLang, state::AppState};

pub(super) use crate::services::catalog_ai::variants;

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct Suggestion {
    pub(super) slug: String,
    title: String,
    summary: String,
    cover_url: Option<String>,
    price: i64,
    #[sqlx(rename = "compatible_builds")]
    compatibility: Vec<String>,
}

pub(super) fn preset(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| matches!(*value, "oc4" | "ocstore3" | "free"))
}

pub(super) async fn suggest(
    State(state): State<AppState>,
    Extension(ActiveLang(locale)): Extension<ActiveLang>,
    Query(query): Query<CatalogQuery>,
) -> Result<impl IntoResponse, AppError> {
    let terms = search_terms(&query);
    if terms.is_empty() {
        return Ok((
            [
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            ],
            bytes::Bytes::from_static(b"[]"),
        ));
    }
    let cache_key = serde_json::to_string(&(
        "search:mod", &locale, search_filters(&query, &terms),
        state.cache.catalog_epoch(), state.cache.locale_epoch(),
    )).map_err(anyhow::Error::from)?;
    let st = &state;
    let payload = state
        .cache
        .get_or_load_search(cache_key, move || async move {
            let results = module_results(st, &locale, &query, &terms, 8).await?;
            let json = serde_json::to_vec(&results).map_err(anyhow::Error::from)?;
            Ok(bytes::Bytes::from(json))
        })
        .await?;
    Ok((
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
        ],
        payload,
    ))
}

// Keep user-controlled delimiters and absent vs empty SQL filters distinct.
fn search_filters<'a>(q: &'a CatalogQuery, terms: &'a [String]) -> impl Serialize + 'a {
    (terms, &q.build, &q.php, q.free_only.unwrap_or(false), preset(&q.preset))
}

#[test]
fn different_search_filters_cannot_alias() {
    let key = |build: Option<&str>, php: Option<&str>| {
        let mut q = CatalogQuery::default();
        q.build = build.map(str::to_owned);
        q.php = php.map(str::to_owned);
        serde_json::to_string(&search_filters(&q, &[])).unwrap()
    };
    assert_ne!(key(None,None), key(Some(""),None));
    assert_ne!(key(Some("x:y"),Some("z")), key(Some("x"),Some("y:z")));
}

pub(super) fn search_terms(query: &CatalogQuery) -> Vec<String> {
    let term: String = query
        .q
        .as_deref()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(120)
        .collect();
    if term.chars().count() < 2 { Vec::new() } else { variants(&term) }
}

pub(super) async fn module_results(
    state: &AppState, locale: &str, query: &CatalogQuery, terms: &[String], limit: i32,
) -> Result<Vec<Suggestion>, AppError> {
    if terms.is_empty() { return Ok(Vec::new()); }
    // Russian results have no locale fallback. Start from the bounded hit set.
    let sql = if locale == "ru" {
        include_str!("search_modules_ru.sql")
    } else {
            "SELECT m.slug,coalesce(l.title,t.title,m.title) AS title,coalesce(l.summary,t.short_summary,m.short_summary) AS summary,
                    coalesce(localized_art(m.id,$2,'wide'),CASE WHEN image.frame_count>1 THEN
                        CASE WHEN image.poster_ready THEN '/media/images/'||image.id||'-poster.avif' END
                        ELSE m.cover_url END) AS cover_url,module_public_unit_price(m.id,m.price_kopecks) AS price,
                    m.compatible_builds
             FROM modules m LEFT JOIN catalog_search_matches($1,$2,$3,$4,$5,
                    CASE WHEN $6::text IS NULL THEN least($7*3,96) ELSE 96 END) hit ON m.id=hit.module_id
             LEFT JOIN listing_policy lp ON lp.module_id=m.id
             LEFT JOIN public_locale_ready l ON $2<>'ru' AND NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$2
             LEFT JOIN module_translations t ON $2<>'ru' AND t.module_id=m.id AND t.lang=$2
             LEFT JOIN media_images image ON image.id=substring(m.cover_url from '^/media/images/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})[.][a-z]+$')::uuid
             WHERE m.status='published' AND catalog_search_preset(m.compatible_builds,m.is_free,$6)
               AND ($2='ru' OR l.lang IS NOT NULL)
               AND ($3::text IS NULL OR $3=ANY(m.compatible_builds))
               AND ($4::text IS NULL OR $4=ANY(m.compatible_php)) AND (NOT $5::boolean OR m.is_free)
               AND (hit.module_id IS NOT NULL OR EXISTS (SELECT 1 FROM unnest($1::text[]) q
                    WHERE strpos(lower(l.title),q)>0 OR q <% lower(l.title)
                    OR websearch_to_tsquery('simple',q) @@ to_tsvector('simple',l.title||' '||l.summary)))
             ORDER BY hit.rank * coalesce(lp.weight,100) / 100.0 DESC NULLS LAST,m.slug LIMIT $7"
    };
    let mut results: Vec<Suggestion> = sqlx::query_as(sql)
        .bind(terms).bind(locale).bind(&query.build).bind(&query.php).bind(query.free_only.unwrap_or(false))
            .bind(preset(&query.preset)).bind(limit).fetch_all(&state.db).await?;
    for item in &mut results {
        if let Some(url) = &mut item.cover_url {
            *url = miropencart_templates::asset_url(url).to_owned();
        }
    }
    Ok(results)
}

#[derive(Serialize, sqlx::FromRow)]
struct DocumentSuggestion {
    module: String,
    title: String,
    url: String,
}

async fn document_results(
    state: &AppState, query: &CatalogQuery, terms: &[String], lang: &str,
) -> Result<Vec<DocumentSuggestion>, AppError> {
    if terms.is_empty() || super::presentation::CURRENT.try_with(|layout| !layout.page("docs")).unwrap_or(false) {
        return Ok(Vec::new());
    }
    let base = format!("{}{}",state.config.docs_origin.as_str().trim_end_matches('/'),miropencart_templates::locale::path(lang,"/"));
    Ok(sqlx::query_as(
        "WITH config AS (SELECT CASE WHEN $4='ru' THEN 'russian'::regconfig ELSE 'simple'::regconfig END AS dict),
         docs AS (
           SELECT m.slug AS module_slug,p.slug,p.id,coalesce(mt.title,m.title) AS module,
                  coalesce(d.title,p.title) AS title,coalesce(d.body_html,p.content_html) AS body
           FROM module_docs_pages p JOIN modules m ON m.id=p.module_id CROSS JOIN config c
           LEFT JOIN public_locale_ready d ON $4<>'ru' AND d.on_docs AND d.path='/'||m.slug||'/'||p.slug AND d.lang=$4
           LEFT JOIN public_locale_ready mt ON $4<>'ru' AND NOT mt.on_docs AND mt.path='/module/'||m.slug AND mt.lang=$4
           WHERE p.is_published AND m.status='published' AND ($4='ru' OR d.lang IS NOT NULL)
             AND catalog_search_preset(m.compatible_builds,m.is_free,$3)
         )
         SELECT d.module,d.title,$2||d.module_slug||'/'||d.slug AS url FROM docs d CROSS JOIN config c
         JOIN LATERAL (
           SELECT max(CASE WHEN strpos(lower(d.title),q)>0 THEN 5 ELSE 0 END
                      + ts_rank_cd(to_tsvector(c.dict,d.title||' '||d.body),websearch_to_tsquery(c.dict,q))) AS rank
           FROM unnest($1::text[]) q
           WHERE strpos(lower(d.title),q)>0
              OR to_tsvector(c.dict,d.title||' '||d.body) @@ websearch_to_tsquery(c.dict,q)
         ) hit ON hit.rank IS NOT NULL
         ORDER BY hit.rank DESC,d.module_slug,d.slug LIMIT 3",
    ).bind(terms).bind(base).bind(preset(&query.preset)).bind(lang)
        .fetch_all(&state.db).await?)
}

pub(super) async fn suggest_all(
    State(state): State<AppState>,
    Extension(ActiveLang(locale)): Extension<ActiveLang>,
    Query(query): Query<CatalogQuery>,
) -> Result<impl IntoResponse, AppError> {
    let terms = search_terms(&query);
    let docs_enabled = super::presentation::CURRENT
        .try_with(|layout| layout.page("docs"))
        .unwrap_or(true);
    let forum_enabled = super::presentation::CURRENT
        .try_with(|layout| layout.page("forum"))
        .unwrap_or(true);
    let blog_enabled = super::presentation::CURRENT
        .try_with(|layout| layout.page("blog"))
        .unwrap_or(true);
    if terms.is_empty() {
        let empty = if query.context.as_deref() == Some("forum") {
            bytes::Bytes::from_static(br#"{"topics":[],"modules":[],"docs":[]}"#)
        } else {
            bytes::Bytes::from_static(br#"{"modules":[],"docs":[],"blog":[]}"#)
        };
        return Ok((
            [
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            ],
            empty,
        ));
    }
    let cache_key = serde_json::to_string(&(
        "search:all", &locale, query.context.as_deref() == Some("forum"),
        search_filters(&query, &terms), docs_enabled, forum_enabled, blog_enabled,
        state.cache.catalog_epoch(), state.cache.locale_epoch(),
        state.cache.content_epoch(), state.cache.forum_epoch(),
    )).map_err(anyhow::Error::from)?;
    let st = &state;
    let payload = state
        .cache
        .get_or_load_search(cache_key, move || async move {
            let value = suggest_all_uncached(st, &locale, &query, &terms, docs_enabled, forum_enabled, blog_enabled).await?;
            let json = serde_json::to_vec(&value).map_err(anyhow::Error::from)?;
            Ok(bytes::Bytes::from(json))
        })
        .await?;
    Ok((
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
        ],
        payload,
    ))
}

async fn suggest_all_uncached(
    state: &AppState,
    locale: &str,
    query: &CatalogQuery,
    terms: &[String],
    docs_enabled: bool,
    forum_enabled: bool,
    blog_enabled: bool,
) -> Result<serde_json::Value, AppError> {
    if query.context.as_deref()==Some("forum") {
        let enabled=forum_enabled;
        let mut topics=Vec::new();
        if enabled && !terms.is_empty() {
            let hits:Vec<(String,String,String)>=sqlx::query_as("SELECT '/forum/'||c.slug||'/'||t.slug,coalesce(l.title,t.title),c.title
            FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id
            LEFT JOIN public_locale_ready l ON $2<>'ru' AND NOT l.on_docs AND l.path='/forum/'||c.slug||'/'||t.slug AND l.lang=$2
            WHERE NOT t.hidden AND EXISTS(SELECT 1 FROM unnest($1::text[]) q WHERE t.search_doc @@ websearch_to_tsquery('simple',q)
            OR word_similarity(q,coalesce(l.title,t.title))>=0.45
            OR EXISTS(SELECT 1 FROM forum_posts p WHERE p.topic_id=t.id AND NOT p.hidden AND p.search_doc @@ websearch_to_tsquery('simple',q)))
            ORDER BY t.is_pinned DESC,t.last_post_at DESC,t.id LIMIT 5")
            .bind(terms).bind(locale).fetch_all(&state.db).await?;
            topics=hits.into_iter().map(|(url,title,module)|serde_json::json!({"url":miropencart_templates::locale::path(locale,&url),"title":title,"module":module})).collect();
        }
        return Ok(serde_json::json!({"topics":topics,"modules":[],"docs":[]}));
    }
    let (modules, mut docs, blog) = tokio::try_join!(
        module_results(state, locale, query, terms, 4),
        async {
            if docs_enabled {
                document_results(state, query, terms, locale).await
            } else {
                Ok(Vec::new())
            }
        },
        async {
            if blog_enabled {
                blog_results(state, terms, locale).await
            } else {
                Ok(Vec::new())
            }
        },
    )?;
    if locale == "ru" && docs.is_empty() && !modules.is_empty() && docs_enabled {
        let slugs: Vec<_> = modules.iter().map(|module| module.slug.as_str()).collect();
        let docs_base = format!("{}/", state.config.docs_origin.as_str().trim_end_matches('/'));
        docs = sqlx::query_as(
            "SELECT m.title AS module,p.title,$2 || m.slug || '/' || p.slug AS url
             FROM modules m JOIN LATERAL (
                 SELECT title,slug FROM module_docs_pages
                 WHERE module_id=m.id AND is_published ORDER BY sort_order,slug LIMIT 1
             ) p ON true
             WHERE m.status='published' AND m.slug=ANY($1)
             ORDER BY array_position($1,m.slug) LIMIT 3"
        ).bind(slugs).bind(docs_base).fetch_all(&state.db).await?;
    }
    let modules: Vec<_> = modules.into_iter().map(|module| {
        let compatibility = super::catalog::card_builds(&module.compatibility);
        serde_json::json!({
            "slug":module.slug, "title":module.title, "summary":module.summary,
            "cover_url":module.cover_url, "price":module.price, "compatibility":compatibility,
        })
    }).collect();
    Ok(serde_json::json!({"modules":modules, "docs":docs, "blog":blog}))
}

async fn blog_results(
    state: &AppState,
    terms: &[String],
    locale: &str,
) -> Result<Vec<serde_json::Value>, AppError> {
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(String, String, String, i32)> = sqlx::query_as(
        "SELECT p.slug,
                coalesce(t_req.title, t_src.title) AS title,
                to_char(p.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY') AS date,
                greatest(1, (char_length(coalesce(t_req.body_html, t_src.content_html)) + 1199) / 1200)::int AS read_minutes
         FROM blog_posts p
         JOIN blog_post_translations t_src ON t_src.post_id = p.id AND t_src.lang = p.source_lang
         LEFT JOIN public_locale_ready t_req ON NOT t_req.on_docs AND t_req.path = '/blog/' || p.slug AND t_req.lang = $2
         WHERE p.is_published AND p.published_at <= now()
           AND ($2 = 'ru' OR p.source_lang = $2 OR t_req.lang IS NOT NULL)
           AND EXISTS (
               SELECT 1 FROM unnest($1::text[]) q
               WHERE strpos(lower(coalesce(t_req.title, t_src.title)), q) > 0
                  OR strpos(lower(coalesce(t_req.summary, t_src.excerpt)), q) > 0
                  OR word_similarity(q, coalesce(t_req.title, t_src.title)) >= 0.45
           )
         ORDER BY p.published_at DESC, p.slug
         LIMIT 3",
    )
    .bind(terms)
    .bind(locale)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(slug, title, date, read_minutes)| {
            let url = miropencart_templates::locale::path(locale, &format!("/blog/{slug}"));
            serde_json::json!({
                "url": url,
                "title": title,
                "module": format!("{date} · {read_minutes} мин"),
            })
        })
        .collect())
}

async fn query_embedding(
    state: &AppState,
    provider: &crate::services::ai_provider::Provider,
    query: &str,
    headers: &axum::http::HeaderMap,
) -> Option<String> {
    use crate::services::{ai_provider, auth};
    use moka::future::Cache;
    use sha2::{Digest, Sha256};
    use std::{sync::LazyLock, time::Duration};

    static EMBED_CACHE: LazyLock<Cache<[u8; 32], String>> = LazyLock::new(|| {
        Cache::builder()
            .max_capacity(512)
            .time_to_live(Duration::from_secs(600))
            .build()
    });
    static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let query = query.trim().to_lowercase();
    let key: [u8; 32] = Sha256::digest(format!("{}\0{query}", provider.settings.embedding_model)).into();
    if let Some(vector) = EMBED_CACHE.get(&key).await {
        return Some(vector);
    }
    let _slot = IN_FLIGHT.try_acquire().ok()?;
    // Double-check after acquiring slot in case another request just populated it.
    if let Some(vector) = EMBED_CACHE.get(&key).await {
        return Some(vector);
    }
    let buyer = super::customer::current(state, headers).await.ok()?.map(|u| u.id);
    if buyer.is_none() {
        let address = (std::env::var("TRUST_PROXY_REAL_IP").as_deref() == Ok("1"))
            .then(|| headers.get("x-real-ip")?.to_str().ok()?.parse::<std::net::IpAddr>().ok())
            .flatten().map(|ip| ip.to_canonical().to_string()).unwrap_or_default();
        if !auth::permit(&state.db, "semantic-search-source", &address, 12, 60).await.ok()?
            || !auth::permit(&state.db, "semantic-search-total", "", 60, 60).await.ok()? {
            return None;
        }
    }
    if !ai_provider::reserve(state, &provider.settings, buyer, 500).await.ok()? {
        return None;
    }
    let embeddings = tokio::time::timeout(Duration::from_secs(2),
        provider.embeddings(&format!("catalog-search:{}", uuid::Uuid::now_v7()), &[query])
    ).await.ok()?.ok()?;
    let vector = serde_json::to_string(embeddings.first()?).ok()?;
    EMBED_CACHE.insert(key, vector.clone()).await;
    Some(vector)
}

pub(super) async fn semantic(
    state: &AppState, query: &str, filters: &CatalogQuery, headers: &axum::http::HeaderMap,
) -> Option<Vec<uuid::Uuid>> {
    use crate::services::{ai_provider, catalog_ai};
    let provider = ai_provider::Provider::load(state).await.ok()?;
    if !provider.settings.vector || !catalog_ai::available(state).await.ok()? { return None; }
    let vector = query_embedding(state, &provider, query, headers).await?;
    let sql = format!("WITH hits AS (
        SELECT m.id, CASE WHEN vector_dims(e.embedding)=vector_dims($2::text::vector)
            THEN e.embedding <=> $2::text::vector ELSE 1.0 END AS distance
        FROM modules m JOIN catalog_embeddings e ON e.module_id=m.id
        WHERE m.status='published' AND e.model=$1 AND e.content_hash=md5({})
        UNION ALL
        SELECT p.module_id, CASE WHEN vector_dims(e.vector_data)=vector_dims($2::text::vector)
            THEN e.vector_data <=> $2::text::vector ELSE 1.0 END
        FROM module_doc_embeddings e JOIN module_docs_pages p ON p.id=e.page_id AND p.is_published
        JOIN module_doc_chunks c ON c.page_id=p.id AND c.position=e.position AND md5(c.body)=e.content_hash
        WHERE e.model=$1
    ) SELECT m.id FROM hits h JOIN modules m ON m.id=h.id WHERE m.status='published' AND h.distance<0.58
       AND ($3::text IS NULL OR $3=ANY(m.compatible_builds)) AND ($4::text IS NULL OR $4=ANY(m.compatible_php))
       AND (NOT $5::boolean OR m.is_free) AND catalog_search_preset(m.compatible_builds,m.is_free,$6)
       GROUP BY m.id ORDER BY min(h.distance),m.id LIMIT 10", catalog_ai::CONTENT);
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(&provider.settings.embedding_model).bind(vector)
        .bind(&filters.build).bind(&filters.php).bind(filters.free_only.unwrap_or(false))
        .bind(preset(&filters.preset)).fetch_all(&state.db).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrects_keyboard_layout() {
        assert_eq!(variants(" Nbymrjaa ")[1], "тинькофф");
        assert_eq!(variants("зфыылуны")[1], "passkeys");
        assert_eq!(variants("54")[0], "54");
    }
}
