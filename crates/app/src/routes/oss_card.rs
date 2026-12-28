use super::{
    admin_access::owner,
    auth::{AdminSession, require_same_origin},
};
use crate::{error::AppError, services::oss_card::Copy, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use uuid::Uuid;

pub async fn read(
    State(st): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    owner(actor)?;
    let data:Value=sqlx::query_scalar("SELECT jsonb_build_object('copy',c.copy,'revision',coalesce(c.revision,0),'pending',coalesce(c.attempted_at>now()-interval '85 seconds',false) AND c.revision=0,
 'module',m.id,'slug',m.slug,'cover',m.cover_url,'status',m.status,'candidate',r.id,'state',r.state,'version',r.version,
 'screens',array(select name from lab_screens where candidate_id=r.id and octet_length(png)>0 order by name limit 24))
 FROM oss_autopilot_drafts d LEFT JOIN oss_cards c ON c.draft_id=d.id LEFT JOIN modules m ON m.id=c.module_id AND m.seller_id=$2
 LEFT JOIN LATERAL (SELECT id,state,version FROM release_candidates WHERE module_id=m.id AND seller_id=m.seller_id AND superseded_by IS NULL ORDER BY created_at DESC LIMIT 1) r ON true
 WHERE d.id=$1 AND d.status='draft_ready'").bind(id).bind(actor.user_id).fetch_optional(&st.db).await?.ok_or(AppError::NotFound)?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(data)).into_response())
}

#[derive(serde::Deserialize)]
pub struct Edit {
    revision: i64,
    prepare: bool,
    copy: Copy,
}
pub async fn save(
    State(st): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(data): Json<Edit>,
) -> Result<Response, AppError> {
    require_same_origin(&st, &headers)?;
    owner(actor)?;
    if !data.copy.valid() {
        return Err(AppError::BadRequest(
            "Проверьте текст и список возможностей.".into(),
        ));
    }
    let mut tx = st.db.begin().await?;
    let topic:String=sqlx::query_scalar("SELECT demand_topic FROM oss_autopilot_drafts WHERE id=$1 AND status='draft_ready' AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=lower(oss_autopilot_drafts.upstream_repo_url)) FOR UPDATE").bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    sqlx::query("INSERT INTO oss_cards(draft_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let rev:i64=sqlx::query_scalar("UPDATE oss_cards SET copy=$2,editor=$3,revision=revision+1,updated_at=now() WHERE draft_id=$1 AND revision=$4 AND module_id IS NULL RETURNING revision").bind(id).bind(json!(data.copy)).bind(actor.user_id).bind(data.revision).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    let mut module = None;
    if data.prepare {
        let section = match topic.as_str() {
            "payment" | "stripe" | "paypal" | "invoice" | "sberbank" => "payments-54fz",
            "security" | "captcha" | "login" | "backup" => "auth-security",
            "telegram" | "sms" | "whatsapp" => "notifications",
            "seo" | "sitemap" | "json-ld" | "redirect" | "analytics" | "discount" => {
                "seo-marketing"
            }
            "contact" | "reviews" => "customer-support",
            "cache" | "webp" | "avif" => "speed-cache",
            _ => "catalog-operations",
        };
        let mid:Uuid=sqlx::query_scalar("INSERT INTO modules(seller_id,category_id,slug,title,short_summary,description_html,price_kopecks,is_free,status,watermark_enabled)
 SELECT $1,id,$2,$3,$4,$5,0,true,'draft',false FROM categories WHERE slug=$6 AND published RETURNING id")
 .bind(actor.user_id).bind(format!("oss-{}",id.simple())).bind(data.copy.title.trim()).bind(data.copy.brief.trim()).bind(data.copy.html()).bind(section).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
        sqlx::query("UPDATE oss_cards SET module_id=$2 WHERE draft_id=$1")
            .bind(id)
            .bind(mid)
            .execute(&mut *tx)
            .await?;
        module = Some(mid);
    }
    tx.commit().await?;
    Ok(Json(json!({"revision":rev,"module":module})).into_response())
}

pub async fn screen(
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    State(st): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path((id, cid, index)): Path<(Uuid, Uuid, u16)>,
) -> Result<Response, AppError> {
    owner(actor)?;
    if index >= 24 {
        return Err(AppError::NotFound);
    }
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT s.png FROM oss_cards o JOIN oss_autopilot_drafts d ON d.id=o.draft_id JOIN modules m ON m.id=o.module_id JOIN release_candidates c ON c.module_id=m.id AND c.seller_id=m.seller_id JOIN lab_screens s ON s.candidate_id=c.id WHERE o.draft_id=$1 AND d.status='draft_ready' AND c.id=$2 AND m.seller_id=$3 AND c.superseded_by IS NULL AND octet_length(s.png)>0 ORDER BY s.name LIMIT 1 OFFSET $4").bind(id).bind(cid).bind(actor.user_id).bind(i64::from(index)).fetch_optional(&st.db).await?.ok_or(AppError::NotFound)?;
    let bytes = if query.contains_key("cover") {
        let _slot = st
            .media_jobs
            .try_acquire()
            .map_err(|_| AppError::BadRequest("Обработка изображений занята.".into()))?;
        tokio::task::spawn_blocking(move || {
            crate::services::import_enrichment::render_branded_cover_png(&bytes)
        })
        .await
        .map_err(anyhow::Error::from)??
    } else {
        bytes
    };
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_TYPE, "image/png"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}
