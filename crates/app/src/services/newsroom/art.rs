use super::*;
use crate::services::media;
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) async fn incoming(
    state: &AppState,
    owner: Uuid,
    sealed: Option<Vec<u8>>,
    value: &Value,
) -> Result<Option<String>> {
    let Some(raw) = sealed else { return Ok(None) };
    let bytes = STANDARD.decode(ai_provider::unseal(&raw)?)?;
    media::letter::ingest(state, owner, &bytes, value["art_inline"] == true).await
}

pub(super) async fn worker(state: &AppState) {
    loop {
        if attach(state).await.is_err() {
            tracing::warn!("editorial cover attachment deferred");
        }
        sleep(Duration::from_secs(5)).await;
    }
}

async fn attach(state: &AppState) -> Result<()> {
    // Network/storage and decoding happen outside the transaction. The final
    // comparison is against the same draft, old selection and exact GPU job.
    let Some((id,draft,owner,job,base,image))=sqlx::query_as::<_,(Uuid,Uuid,Uuid,Uuid,String,Option<Vec<u8>>)>(
    "SELECT l.id,d.id,l.owner_id,l.art_job,l.art_base,CASE WHEN b.finished IS NOT NULL THEN b.image END
     FROM editorial_letters l JOIN ai_blog_drafts d ON l.draft_id=d.id AND l.owner_id=d.author_id
     LEFT JOIN blog_art b ON b.draft=d.id AND b.job=l.art_job
     WHERE l.art_state='pending' AND l.status='done' AND d.status='ready'
     AND (b.finished IS NOT NULL OR b.job IS NULL OR (b.attempts=3 AND b.until_at<now()) OR b.queued<now()-interval '65 minutes')
     ORDER BY l.id LIMIT 1").fetch_optional(&state.db).await? else {return Ok(())};
    let selected = if let Some(bytes) = image {
        let saved = async {
            media::check_art(&bytes).await?;
            let saved = media::import(state, Some(owner), &bytes, false).await?;
            ensure!(
                saved.url.ends_with(".avif")
                    && (saved.width, saved.height, saved.frames) == (1280, 720, 1),
                "cover"
            );
            Ok::<_, anyhow::Error>(saved.url)
        }
        .await;
        if saved.is_err() {
            tracing::warn!(%draft,"cannot persist letter artwork");
        }
        saved.ok()
    } else {
        None
    };
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT FROM editorial_mailbox FOR SHARE")
        .execute(&mut *tx)
        .await?;
    let Some((current,same,requested))=sqlx::query_as::<_,(String,bool,bool)>(
        "SELECT d.cover_url, EXISTS(SELECT FROM blog_art WHERE draft=d.id AND job=$3 AND finished IS NOT NULL),l.copy_revision IS NOT NULL
         FROM editorial_letters l JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
         WHERE l.id=$1 AND d.id=$2 AND l.art_job=$3 AND l.art_state='pending' AND d.status='ready' AND l.status='done'
         FOR UPDATE OF l,d").bind(id).bind(draft).bind(job).fetch_optional(&mut *tx).await? else {return Ok(())};
    let (status, url) = if current != base {
        ("manual", current)
    } else if let Some(url) = selected.filter(|_| same) {
        sqlx::query("UPDATE ai_blog_drafts SET cover_url=$2 WHERE id=$1")
            .bind(draft)
            .bind(&url)
            .execute(&mut *tx)
            .await?;
        ("ready", url)
    } else {
        ("failed", current)
    };
    sqlx::query("UPDATE editorial_letters l SET art_state=$2,
        art_previous=CASE WHEN $2='ready' AND art_base<>$3 THEN art_base ELSE art_previous END,
        art_reverted=CASE WHEN $2='ready' THEN false ELSE art_reverted END,art_base=$3,art_nonce=gen_random_uuid(),
        confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL,max_photo=NULL,
        max_attempts=0,max_error=false,max_due=CASE WHEN l.encrypted IS NOT NULL AND m.settings->>'enabled'='true'
        AND m.settings->>'max_enabled'='true' AND coalesce(m.settings->>'max_result','true')='true' THEN now() END
        FROM editorial_mailbox m WHERE l.id=$1 AND l.owner_id=m.owner_id").bind(id).bind(status).bind(url).execute(&mut *tx).await?;
    let published = if requested {
        super::mail_release::try_copy(state, &mut tx, id).await?.0
    } else {
        None
    };
    tx.commit().await?;
    if let Some(path) = published {
        super::mail_release::after(state, &path).await;
    }
    Ok(())
}
