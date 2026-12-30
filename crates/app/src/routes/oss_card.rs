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
 'layout',c.cover_layout,'topic',d.demand_topic,'backdrop',c.backdrop,'backgrounds',(SELECT jsonb_agg(jsonb_build_object('key',b.image,'label',b.label,'topic',b.topic,'url','/media/images/'||i.id||'.'||i.extension) ORDER BY b.added DESC) FROM oss_backgrounds b JOIN media_images i ON b.image=i.id),
 'module',m.id,'slug',m.slug,'cover',coalesce(m.cover_url,c.cover_url),'prompt',coalesce(c.art_prompt,c.cover_prompt),'drawing',c.art_job IS NOT NULL,'artFailed',c.art_failed,'autoDocs',(select auto_docs from oss_autopilot_settings where id=1),'status',m.status,'candidate',r.id,'state',r.state,'version',r.version,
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
    layout: Option<super::covers::Layout>,
    backdrop: Option<String>,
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
    let prepared=if let Some(layout)=&data.layout{
        Some(super::covers::source(&st,layout).await?)
    }else{None};
    let mut tx = st.db.begin().await?;
    let topic:String=sqlx::query_scalar("SELECT demand_topic FROM oss_autopilot_drafts WHERE id=$1 AND status='draft_ready' AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=lower(oss_autopilot_drafts.upstream_repo_url)) FOR UPDATE").bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    sqlx::query("INSERT INTO oss_cards(draft_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let rev:i64=sqlx::query_scalar("UPDATE oss_cards SET copy=$2,editor=$3,revision=revision+1,updated_at=now() WHERE draft_id=$1 AND revision=$4 AND module_id IS NULL RETURNING revision").bind(id).bind(json!(data.copy)).bind(actor.user_id).bind(data.revision).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    if let Some(url)=&prepared{
        if sqlx::query("UPDATE oss_cards SET cover_url=$2,backdrop=$3,cover_layout=$4 WHERE draft_id=$1 AND art_job IS NULL")
        .bind(id).bind(url).bind(data.backdrop).bind(json!(data.layout)).execute(&mut *tx).await?.rows_affected()!=1{return Err(AppError::EditConflict)}
    }
    let mut module = None;
    if data.prepare {
        if sqlx::query_scalar::<_, bool>(
            "SELECT art_job IS NOT NULL OR coalesce(ai_started_at>now()-interval '30 seconds',false) FROM oss_cards WHERE draft_id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(AppError::EditConflict);
        }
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
        let mid:Uuid=sqlx::query_scalar("INSERT INTO modules(seller_id,category_id,slug,title,short_summary,description_html,price_kopecks,is_free,status,watermark_enabled,cover_url)
 SELECT $1,id,$2,$3,$4,$5,0,true,'draft',false,(SELECT cover_url FROM oss_cards WHERE draft_id=$7) FROM categories WHERE slug=$6 AND published RETURNING id")
 .bind(actor.user_id).bind(format!("oss-{}",id.simple())).bind(data.copy.title.trim()).bind(data.copy.brief.trim()).bind(data.copy.html()).bind(section).bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
        sqlx::query("UPDATE oss_cards SET module_id=$2 WHERE draft_id=$1")
            .bind(id)
            .bind(mid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO cover_recipes(module_id,layout,original) SELECT module_id,cover_layout,cover_url FROM oss_cards WHERE draft_id=$1 AND cover_layout IS NOT NULL")
            .bind(id).execute(&mut *tx).await?;
        if !data.copy.docs.is_empty() {
            let html = crate::services::docs_markup::answer(&data.copy.docs);
            sqlx::query("INSERT INTO module_docs_pages(module_id,slug,title,content_html,content_json) VALUES($1,'guide','Руководство по модулю',$2,$3)").bind(mid).bind(html).bind(json!({"markdown":data.copy.docs})).execute(&mut *tx).await?;
        }
        module = Some(mid);
    }
    tx.commit().await?;
    if data.prepare {
        st.cache.bump_content();
    }
    Ok(Json(json!({"revision":rev,"module":module,"cover":prepared})).into_response())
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
    let bytes = crate::services::media::private_preview(&st, &bytes).await?;
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_TYPE, "image/avif"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

#[derive(serde::Deserialize)]
pub struct Generate {
    revision: i64,
    kind: String,
    #[serde(default)]
    prompt: String,
}
pub async fn generate(
    State(st): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(data): Json<Generate>,
) -> Result<Response, AppError> {
    use crate::services::{
        ai_provider::{Provider, reserve},
        oss_card,
    };
    require_same_origin(&st, &headers)?;
    owner(actor)?;
    let prompt = data.prompt.trim();
    if !matches!(data.kind.as_str(), "cover" | "text" | "docs")
        || (data.kind == "cover"
            && (!(10..=900).contains(&prompt.chars().count()) || prompt.contains('\0')))
    {
        return Err(AppError::BadRequest("Проверьте задание для ИИ.".into()));
    }
    let mut p = Provider::load(&st)
        .await
        .map_err(|_| AppError::BadRequest("Проверьте подключение ИИ.".into()))?;
    if !p.settings.drafts {
        return Err(AppError::BadRequest("Включите ИИ для черновиков.".into()));
    }
    sqlx::query("INSERT INTO oss_cards(draft_id) SELECT id FROM oss_autopilot_drafts WHERE id=$1 AND status='draft_ready' ON CONFLICT DO NOTHING").bind(id).execute(&st.db).await?;
    let (repo,sha,title,summary):(String,String,String,String)=sqlx::query_as("UPDATE oss_cards c SET ai_started_at=now() FROM oss_autopilot_drafts d WHERE c.draft_id=$1 AND d.id=c.draft_id AND d.status='draft_ready' AND c.module_id IS NULL AND c.revision=$2 AND ($3 OR c.art_job IS NULL) AND (c.ai_started_at IS NULL OR c.ai_started_at<now()-interval '30 seconds') AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=lower(d.upstream_repo_url)) RETURNING d.upstream_repo_url,d.upstream_commit_sha,d.title,d.summary").bind(id).bind(data.revision).bind(data.kind != "cover").fetch_optional(&st.db).await?.ok_or(AppError::EditConflict)?;
    if data.kind == "cover" {
        if !reserve(
            &st,
            &p.settings,
            Some(actor.user_id),
            prompt.len() as i64 + 1500,
        )
        .await?
        {
            return Err(AppError::BadRequest("Исчерпан лимит ИИ.".into()));
        }
        let job = p
            .queue_cover(prompt, Uuid::new_v4())
            .await
            .map_err(|_| AppError::BadRequest("Не удалось поставить обложку в очередь.".into()))?;
        if sqlx::query("UPDATE oss_cards SET art_job=$2,art_user=$3,art_prompt=$4,art_started=now(),ai_started_at=NULL,art_failed=false WHERE draft_id=$1 AND module_id IS NULL AND art_job IS NULL AND EXISTS(SELECT FROM oss_autopilot_drafts WHERE id=$1 AND status='draft_ready' AND upstream_commit_sha=$5)").bind(id).bind(job).bind(actor.user_id).bind(prompt).bind(sha).execute(&st.db).await?.rows_affected()!=1{return Err(AppError::EditConflict)}
        oss_card::watch(st, id, job, actor.user_id);
        return Ok(Json(json!({"drawing":true})).into_response());
    }
    let copy = oss_card::compose(
        &st,
        id,
        &mut p,
        &repo,
        &sha,
        &title,
        &summary,
        data.kind == "docs",
    )
    .await
    .map_err(|_| AppError::BadRequest("Проверьте настройки ИИ и материалы автора.".into()))?;
    if sqlx::query("UPDATE oss_cards SET ai_started_at=NULL WHERE draft_id=$1 AND revision=$2 AND module_id IS NULL").bind(id).bind(data.revision).execute(&st.db).await?.rows_affected()!=1{return Err(AppError::EditConflict)}
    Ok(Json(json!({"copy":copy})).into_response())
}

#[derive(serde::Deserialize)]
pub struct Background {
    image: Uuid,
    label: String,
    topic: String,
}
pub async fn add_background(
    State(st): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Json(data): Json<Background>,
) -> Result<Json<Value>, AppError> {
    require_same_origin(&st, &headers)?;
    owner(actor)?;
    if !(1..=60).contains(&data.label.trim().chars().count())
        || !matches!(
            data.topic.as_str(),
            "auth"
                | "pay"
                | "ship"
                | "seo"
                | "speed"
                | "catalog"
                | "sync"
                | "support"
                | "analytics"
                | "design"
        )
    {
        return Err(AppError::BadRequest("Укажите тему и название фона.".into()));
    }
    let url:String=sqlx::query_scalar("WITH saved AS (INSERT INTO oss_backgrounds(image,label,topic) SELECT id,$2,$3 FROM media_images WHERE id=$1 AND uploaded_by=$4 AND frame_count=1 AND width>=640 AND height>=360 ON CONFLICT(image) DO UPDATE SET label=$2,topic=$3 RETURNING image) SELECT '/media/images/'||id||'.'||extension FROM saved JOIN media_images ON id=image").bind(data.image).bind(data.label.trim()).bind(&data.topic).bind(actor.user_id).fetch_optional(&st.db).await?.ok_or_else(||AppError::BadRequest("Нужна статичная картинка от 640 × 360.".into()))?;
    Ok(Json(
        json!({"key":data.image,"label":data.label,"topic":data.topic,"url":url}),
    ))
}
