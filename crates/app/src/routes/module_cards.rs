use crate::{error::AppError, i18n::ActiveLang, state::AppState};
use axum::{
    Extension,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Redirect},
};
use uuid::Uuid;

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct Lookup {
    ids: String,
    slug: String,
    q: String,
}

pub(super) async fn follow(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Redirect, AppError> {
    let slug: String = sqlx::query_scalar(
        "SELECT slug FROM modules WHERE id=$1 AND status='published' AND NOT is_demo",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(Redirect::temporary(&format!("/module/{slug}")))
}

pub(super) async fn cards(
    State(s): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(q): Query<Lookup>,
) -> Result<impl IntoResponse, AppError> {
    let mut ids = Vec::new();
    if !q.ids.is_empty() {
        for raw in q.ids.split(',') {
            if ids.len() >= 24 {
                return Err(AppError::BadRequest("Слишком много модулей".into()));
            }
            ids.push(Uuid::parse_str(raw).map_err(|_| AppError::NotFound)?);
        }
        ids.sort_unstable();
        ids.dedup();
    }
    let slug = q.slug;
    if slug.len() > 140 || q.q.len() > 320 {
        return Err(AppError::NotFound);
    }
    let terms = if ids.is_empty() && slug.is_empty() && q.q.trim().chars().count() >= 2 {
        super::search::variants(q.q.trim())
    } else {
        vec![]
    };
    let key = format!(
        "embeds:{lang}:{}:{}:{ids:?}:{slug:?}:{terms:?}",
        s.cache.catalog_epoch(),
        s.cache.locale_epoch()
    );
    let cache = s.cache.clone();
    let data=cache.get_or_load_search(key,move || async move{
        let mut rows:Vec<serde_json::Value>=sqlx::query_scalar(
        "WITH candidates AS (
           SELECT id,0::float8 AS score FROM modules WHERE id=ANY($1) OR ($2<>'' AND slug=$2)
           UNION ALL
           SELECT module_id,rank::float8 FROM catalog_search_matches($3,$4,NULL,NULL,false,32) WHERE cardinality($3)>0
           UNION ALL
           (SELECT id,0::float8 FROM modules WHERE cardinality($3)=0 AND cardinality($1)=0 AND $2='' AND status='published' AND NOT is_demo ORDER BY sales_count DESC,slug LIMIT 12)
         )
         SELECT jsonb_build_object('id',m.id,'slug',m.slug,'title',coalesce(l.title,t.title,m.title),
            'summary',coalesce(l.summary,t.short_summary,m.short_summary),'version',m.current_version,
            'category',coalesce(c.translations->>$4,c.name_ru),'cover',coalesce(localized_art(m.id,$4,'wide'),m.cover_url),
            'price',p.price,'old',CASE WHEN m.previous_price_kopecks>p.price THEN m.previous_price_kopecks END,
            'compatibility',m.compatible_builds,'rating',m.rating_avg,'reviews',m.reviews_count,
            'author',u.display_name,'verified',u.seller_status='approved','authorSlug',u.author_slug,
            'demo',m.publisher_trial_url,'minutes',CASE WHEN cardinality($1)=1 THEN (
              SELECT CASE WHEN count(*)>=5 THEN greatest(1,round(avg(extract(epoch from (reply.ts-first.ts)))/60)::int) END
              FROM (SELECT id,buyer_id FROM conversations WHERE seller_id=u.id ORDER BY updated_at DESC LIMIT 30) recent
              JOIN LATERAL (SELECT created_at ts FROM direct_messages WHERE conversation_id=recent.id AND sender_id=recent.buyer_id ORDER BY created_at LIMIT 1) first ON true
              JOIN LATERAL (SELECT created_at ts FROM direct_messages WHERE conversation_id=recent.id AND sender_id=u.id AND created_at>=first.ts ORDER BY created_at LIMIT 1) reply ON true
            ) END)
         FROM candidates h JOIN modules m ON m.id=h.id JOIN users u ON u.id=m.seller_id
         LEFT JOIN categories c ON c.id=m.category_id
         LEFT JOIN public_locale_ready l ON $4<>'ru' AND NOT l.on_docs AND l.path='/module/'||m.slug AND l.lang=$4
         LEFT JOIN module_translations t ON $4<>'ru' AND t.module_id=m.id AND t.lang=$4
         CROSS JOIN LATERAL (SELECT module_public_unit_price(m.id,m.price_kopecks) price) p
         WHERE m.status='published' AND NOT m.is_demo AND NOT u.is_anonymized
         ORDER BY h.score DESC,m.sales_count DESC,m.slug LIMIT 24")
        .bind(ids).bind(slug).bind(terms).bind(lang).fetch_all(&s.db).await?;
        for row in &mut rows{
            if let Some(path)=row["cover"].as_str(){
                row["cover"]=miropencart_templates::asset_url(path).to_owned().into();
            }
        }
        Ok(bytes::Bytes::from(serde_json::to_vec(&rows).map_err(anyhow::Error::from)?))
    }).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        data,
    ))
}
