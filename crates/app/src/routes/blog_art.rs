use super::{
    auth::{AdminSession, require_same_origin},
    visitor::no_store,
};
use crate::{error::AppError, state::AppState};
use axum::{
    Form, Json,
    body::Bytes,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::Response,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(serde::Deserialize)]
pub struct Brief {
    prompt: String,
    source: Option<Uuid>,
    quality: Option<String>,
}

pub async fn create(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
    Form(f): Form<Brief>,
) -> Result<Response, AppError> {
    require_same_origin(&s, &h)?;
    let p = f.prompt.trim();
    if !(8..=900).contains(&p.chars().count()) || p.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "Укажите сюжет в одной строке от 8 до 900 символов.".into(),
        ));
    }
    if let Some(source)=f.source {
        let steps=match f.quality.as_deref(){
            Some("low")=>4,
            Some("medium")=>8,
            Some("high")|None=>40,
            _=>return Err(AppError::BadRequest("Выберите режим обработки.".into()))
        };
        // A pending row with an image keeps the verified input until the lease is fulfilled.
        let instruction=format!("{steps} {p}");
        if instruction.chars().count()>900 {
            return Err(AppError::BadRequest("Сократите описание правки до 897 символов.".into()));
        }
        let job:Uuid=sqlx::query_scalar("UPDATE blog_art b SET job=uuidv7(),prompt=$4,queued=now(),
            until_at=now(),lease=null,attempts=0,finished=null FROM ai_blog_drafts d
            WHERE d.id=$1 AND d.author_id=$2 AND d.status='ready' AND b.draft=d.id AND b.job=$3
              AND b.finished IS NOT NULL AND b.image IS NOT NULL RETURNING b.job")
            .bind(id).bind(a.user_id).bind(source).bind(instruction).fetch_optional(&s.db).await?.ok_or(AppError::EditConflict)?;
        return Ok(no_store(Json(json!({"job":job}))));
    }
    let job:Uuid=sqlx::query_scalar("INSERT INTO blog_art(draft,prompt)
 SELECT id,$3 FROM ai_blog_drafts WHERE id=$1 AND author_id=$2 AND status='ready'
 ON CONFLICT(draft) DO UPDATE SET job=excluded.job,prompt=excluded.prompt,queued=now(),until_at=now(),lease=null,attempts=0,image=null,finished=null
 WHERE blog_art.finished IS NOT NULL OR (blog_art.attempts=3 AND blog_art.until_at<now())
 RETURNING job").bind(id).bind(a.user_id).bind(p).fetch_optional(&s.db).await?.ok_or(AppError::EditConflict)?;
    Ok(no_store(Json(json!({"job":job}))))
}

pub async fn status(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let (job,phase,online,attached): (Option<Uuid>,String,bool,Option<String>)=sqlx::query_as("SELECT b.job,CASE
 WHEN b.job IS NULL THEN 'empty'
 WHEN l.art_state='pending' AND b.finished IS NOT NULL THEN 'attaching'
 WHEN b.finished IS NOT NULL THEN 'ready'
 WHEN b.until_at>now() THEN 'running' WHEN b.attempts=3 THEN 'failed' ELSE 'queued' END,
 EXISTS(SELECT FROM blog_art_worker WHERE seen_at>now()-interval '16 minutes'),
 CASE WHEN l.art_state='ready' AND l.art_base=d.cover_url THEN d.cover_url END
 FROM ai_blog_drafts d LEFT JOIN blog_art b ON b.draft=d.id
 LEFT JOIN editorial_letters l ON l.draft_id=d.id AND l.owner_id=d.author_id AND l.art_job=b.job AND l.status='done'
 WHERE d.id=$1 AND d.author_id=$2 AND d.status='ready'")
 .bind(id).bind(a.user_id).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok(no_store(Json(
        json!({"job":job,"phase":phase,"online":online,"attached":attached}),
    )))
}
pub async fn preview(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(job): Path<Uuid>,
) -> Result<Response, AppError> {
    let data:Vec<u8>=sqlx::query_scalar("SELECT b.image FROM blog_art b JOIN ai_blog_drafts d ON b.draft=d.id WHERE b.job=$1 AND b.finished IS NOT NULL AND d.status='ready' AND d.author_id=$2")
 .bind(job).bind(a.user_id).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok(no_store((
        [
            ("content-type", "image/avif"),
            ("x-content-type-options", "nosniff"),
            ("cross-origin-resource-policy", "same-origin"),
        ],
        data,
    )))
}

async fn worker(s: &AppState, h: &HeaderMap) -> Result<(), AppError> {
    let token = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|x| x.len() == 64)
        .ok_or(AppError::Unauthorized)?;
    let allowed: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM blog_art_worker WHERE digest=$1)")
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .fetch_one(&s.db)
            .await?;
    if !allowed {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}
pub async fn claim(State(s): State<AppState>, h: HeaderMap) -> Result<Response, AppError> {
    worker(&s, &h).await?;
    sqlx::query("UPDATE blog_art_worker SET seen_at=now() WHERE seen_at IS NULL OR seen_at<now()-interval '2 minutes'").execute(&s.db).await?;
    sqlx::query("DELETE FROM blog_art WHERE draft IN (SELECT draft FROM blog_art WHERE queued<now()-interval '14 days' LIMIT 50)").execute(&s.db).await?;
    if h.get("x-art-edit").is_some_and(|v|v=="1") {
        use base64::Engine;
        let row:Option<(Uuid,Uuid,String,Vec<u8>)>=sqlx::query_as("WITH next AS (
            SELECT b.draft FROM blog_art b JOIN ai_blog_drafts d ON d.id=b.draft
            WHERE b.finished IS NULL AND b.image IS NOT NULL AND b.attempts<3
              AND b.until_at<=now() AND d.status='ready'
            ORDER BY b.until_at,b.queued LIMIT 1 FOR UPDATE OF b SKIP LOCKED)
            UPDATE blog_art b SET attempts=attempts+1,lease=gen_random_uuid(),until_at=now()+interval '20 minutes'
            FROM next WHERE next.draft=b.draft RETURNING job,lease,prompt,image")
            .fetch_optional(&s.db).await?;
        return Ok(no_store(Json(row.map(|(job,lease,command,image)| {
            json!([job,lease,command,base64::engine::general_purpose::STANDARD.encode(image)])
        }))));
    }
    let rows: Vec<(Uuid,Uuid,String)>=sqlx::query_as("WITH batch AS (
 SELECT b.draft FROM blog_art b JOIN ai_blog_drafts d ON d.id=b.draft
 WHERE b.finished IS NULL AND b.image IS NULL AND b.attempts<3 AND b.until_at<=now() AND d.status='ready'
 ORDER BY b.until_at,b.queued LIMIT 6 FOR UPDATE OF b SKIP LOCKED)
 UPDATE blog_art b SET attempts=attempts+1,lease=gen_random_uuid(),until_at=now()+interval '20 minutes'
 FROM batch WHERE batch.draft=b.draft RETURNING job,lease,prompt").fetch_all(&s.db).await?;
    Ok(no_store(Json(rows)))
}
pub async fn finish(
    State(s): State<AppState>,
    Path(job): Path<Uuid>,
    h: HeaderMap,
    data: Bytes,
) -> Result<Response, AppError> {
    worker(&s, &h).await?;
    let lease = h
        .get("x-art-lease")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or(AppError::Forbidden)?;
    let done:bool=sqlx::query_scalar("SELECT finished IS NOT NULL FROM blog_art WHERE job=$1 AND lease=$2 AND (finished IS NOT NULL OR until_at>now())").bind(job).bind(lease).fetch_optional(&s.db).await?.ok_or(AppError::EditConflict)?;
    if !done {
        crate::services::media::check_art(&data).await?;
        let count=sqlx::query("UPDATE blog_art b SET image=$3,finished=now(),prompt='[удалено]' FROM ai_blog_drafts d WHERE b.draft=d.id AND d.status='ready' AND b.job=$1 AND b.lease=$2 AND b.until_at>now() AND b.finished IS NULL")
 .bind(job).bind(lease).bind(data.as_ref()).execute(&s.db).await?;
        if count.rows_affected() != 1 {
            return Err(AppError::EditConflict);
        }
    }
    Ok(no_store(Json(json!({"ok":true}))))
}
