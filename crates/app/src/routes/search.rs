use axum::{
    Json,
    extract::{Extension, Query, State},
    http::{HeaderValue, header},
    response::IntoResponse,
};
use serde::Serialize;

use super::catalog::CatalogQuery;
use crate::{error::AppError, i18n::ActiveLang, state::AppState};

pub(super) fn variants(query: &str) -> Vec<String> {
    let source = query.trim().to_lowercase();
    let alias = (source.contains("тинькоф") && !source.contains("тинькофф"))
        .then(|| source.replace("тинькоф", "тинькофф"));
    let mut variants = vec![source.clone()];
    const EN: &str = "`qwertyuiop[]asdfghjkl;'zxcvbnm,.";
    const RU: &str = "ёйцукенгшщзхъфывапролджэячсмитьбю";
    let cyrillic = source
        .chars()
        .any(|character| ('а'..='я').contains(&character) || character == 'ё');
    let (keys, letters) = if cyrillic { (RU, EN) } else { (EN, RU) };
    let corrected: String = source
        .chars()
        .map(|character| {
            keys.chars()
                .zip(letters.chars())
                .find_map(|(key, letter)| (key == character).then_some(letter))
                .unwrap_or(character)
        })
        .collect();
    if corrected != source {
        variants.push(corrected);
    }
    variants.extend(alias);
    variants
}

#[derive(Serialize, sqlx::FromRow)]
struct Suggestion {
    slug: String,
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
    let results = module_results(&state, &locale, &query, &terms, 8).await?;
    Ok(([(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))], Json(results)))
}

fn search_terms(query: &CatalogQuery) -> Vec<String> {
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

async fn module_results(
    state: &AppState, locale: &str, query: &CatalogQuery, terms: &[String], limit: i32,
) -> Result<Vec<Suggestion>, AppError> {
    if terms.is_empty() { return Ok(Vec::new()); }
    let mut results: Vec<Suggestion> = sqlx::query_as(
            "SELECT m.slug,coalesce(l.title,t.title,m.title) AS title,coalesce(l.summary,t.short_summary,m.short_summary) AS summary,
                    CASE WHEN image.frame_count>1 THEN
                        CASE WHEN image.poster_ready THEN '/media/images/'||image.id||'-poster.avif' END
                        ELSE m.cover_url END AS cover_url,module_public_unit_price(m.id,m.price_kopecks) AS price,
                    m.compatible_builds
             FROM modules m LEFT JOIN catalog_search_matches($1,$2,$3,$4,$5,
                    CASE WHEN $6::text IS NULL THEN $7 ELSE 96 END) hit ON m.id=hit.module_id
             LEFT JOIN public_locale_ready l ON NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$2
             LEFT JOIN module_translations t ON t.module_id=m.id AND t.lang=$2
             LEFT JOIN media_images image ON image.id=substring(m.cover_url from '^/media/images/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})[.][a-z]+$')::uuid
             WHERE m.status='published' AND catalog_search_preset(m.compatible_builds,m.is_free,$6)
               AND ($2='ru' OR l.lang IS NOT NULL)
               AND ($3::text IS NULL OR $3=ANY(m.compatible_builds))
               AND ($4::text IS NULL OR $4=ANY(m.compatible_php)) AND (NOT $5::boolean OR m.is_free)
               AND (hit.module_id IS NOT NULL OR EXISTS (SELECT 1 FROM unnest($1::text[]) q
                    WHERE strpos(lower(l.title),q)>0 OR q <% lower(l.title)
                    OR websearch_to_tsquery('simple',q) @@ to_tsvector('simple',l.title||' '||l.summary)))
             ORDER BY hit.rank DESC NULLS LAST,m.slug LIMIT $7"
        ).bind(terms).bind(locale).bind(&query.build).bind(&query.php).bind(query.free_only.unwrap_or(false))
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
           LEFT JOIN public_locale_ready d ON d.on_docs AND d.path='/'||m.slug||'/'||p.slug AND d.lang=$4
           LEFT JOIN public_locale_ready mt ON NOT mt.on_docs AND mt.path='/module/'||m.slug AND mt.lang=$4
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
    let (modules, mut docs) = tokio::try_join!(
        module_results(&state, &locale, &query, &terms, 4),
        document_results(&state, &query, &terms, &locale),
    )?;
    if locale == "ru" && docs.is_empty() && !modules.is_empty()
        && super::presentation::CURRENT.try_with(|layout| layout.page("docs")).unwrap_or(true)
    {
        let slugs: Vec<_> = modules.iter().map(|module| module.slug.as_str()).collect();
        docs = sqlx::query_as(
            "SELECT m.title AS module,p.title,$2 || m.slug || '/' || p.slug AS url
             FROM modules m JOIN LATERAL (
                 SELECT title,slug FROM module_docs_pages
                 WHERE module_id=m.id AND is_published ORDER BY sort_order,slug LIMIT 1
             ) p ON true
             WHERE m.status='published' AND m.slug=ANY($1)
             ORDER BY array_position($1,m.slug) LIMIT 3"
        ).bind(slugs).bind(state.config.docs_origin.as_str()).fetch_all(&state.db).await?;
    }
    let modules: Vec<_> = modules.into_iter().map(|module| {
        let compatibility = super::catalog::card_builds(&module.compatibility);
        serde_json::json!({
            "slug":module.slug, "title":module.title, "summary":module.summary,
            "cover_url":module.cover_url, "price":module.price, "compatibility":compatibility,
        })
    }).collect();
    Ok(([(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(serde_json::json!({"modules":modules, "docs":docs}))))
}

pub(super) async fn semantic(
    state: &AppState,
    query: &str,
    filters: &CatalogQuery,
    buyer: uuid::Uuid,
) -> Option<Vec<uuid::Uuid>> {
    use crate::services::{ai_provider, docs_ai};
    let provider = ai_provider::Provider::load(state).await.ok()?;
    if !provider.settings.vector || !docs_ai::available(state).await.ok()? {
        return None;
    }
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM module_doc_embeddings WHERE model=$1 LIMIT 1)",
    )
    .bind(&provider.settings.embedding_model)
    .fetch_one(&state.db)
    .await
    .ok()?;
    if !available
        || !ai_provider::reserve(state, &provider.settings, Some(buyer), 500)
            .await
            .ok()?
    {
        return None;
    }
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        provider.embeddings(
            &format!("catalog-search:{}", uuid::Uuid::now_v7()),
            &[query.to_owned()],
        ),
    )
    .await
    .ok()?
    .ok()?;
    let vector = serde_json::to_string(result.first()?).ok()?;
    sqlx::query_scalar(
        "WITH candidates AS (
           SELECT p.module_id, min(CASE WHEN vector_dims(e.vector_data)=vector_dims($2::text::vector)
             THEN e.vector_data <=> $2::text::vector ELSE 1.0 END) AS distance
           FROM module_doc_embeddings e JOIN module_docs_pages p ON p.id=e.page_id AND p.is_published
           JOIN module_doc_chunks c ON c.page_id=p.id AND c.position=e.position AND md5(c.body)=e.content_hash
           JOIN modules m ON m.id=p.module_id AND m.status='published'
           WHERE e.model=$1 AND ($3::text IS NULL OR $3=ANY(m.compatible_builds))
             AND ($4::text IS NULL OR $4=ANY(m.compatible_php)) AND (NOT $5::boolean OR m.is_free)
             AND catalog_search_preset(m.compatible_builds,m.is_free,$6)
           GROUP BY p.module_id
         )
         SELECT module_id FROM candidates WHERE distance<0.58 ORDER BY distance,module_id LIMIT 10",
    ).bind(&provider.settings.embedding_model).bind(vector).bind(&filters.build).bind(&filters.php)
        .bind(filters.free_only.unwrap_or(false)).bind(preset(&filters.preset)).fetch_all(&state.db).await.ok()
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
