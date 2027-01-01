//! Site-only publication shared by explicit MAX confirmation and signed final copy.
use super::*;
use miropencart_templates::MailOptions;
use sqlx::{Postgres, Transaction, types::Json};

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn eligible<'a>(
    c: &MailOptions,
    v: &'a Value,
    since: Option<i64>,
    now: i64,
) -> Option<&'a str> {
    let since = since?;
    let fresh = |key: &str| {
        v[key]
            .as_i64()
            .is_some_and(|t| (since..=now + 300).contains(&t))
    };
    let digest = v["copy_digest"].as_str()?;
    (c.publish_copy
        && c.enabled
        && c.automatic
        && v["kind"] == "copy"
        && v["error"].is_null()
        && c.senders.split_whitespace().any(|a| v["sender"] == a)
        && v["subject"].as_str().is_some_and(|s| {
            !s.trim().is_empty() && s.chars().count() <= 160 && !s.trim_start().starts_with('[')
        })
        && fresh("signed_at")
        && fresh("received_at")
        && digest.len() == 64
        && digest.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(digest)
}

pub(super) async fn publish(
    state: &AppState,
    tx: &mut Tx<'_>,
    id: Uuid,
    owner: Uuid,
    draft: Uuid,
    d: &DraftContent,
    cover: &str,
    automatic: bool,
) -> Result<Option<String>> {
    ensure!(d.valid() && cover.len() <= 400, "invalid");
    let kind = sqlx::query_scalar::<_, String>(
        "SELECT destination FROM editorial_letters l WHERE id=$1 AND owner_id=$2 AND draft_id=$3
         AND status='done' AND released_post IS NULL AND released_news IS NULL
         AND (copy_revision IS NOT NULL)=$4 AND NOT EXISTS (SELECT FROM site_news n WHERE n.origin_letter=l.id)
         FOR UPDATE")
        .bind(id).bind(owner).bind(draft).bind(automatic).fetch_one(&mut **tx).await?;
    let blog = kind == "blog";
    let slug = format!("{kind}-{}", id.simple());
    let path = format!("/{kind}/{slug}");
    let html = crate::routes::media::clean_editor_html(&crate::routes::news::markdown(&d.content));
    if html.trim().is_empty() {
        return Ok(None);
    }
    let rules = crate::services::autopublish::dispatch::options(&mut **tx).await?;
    let published = if blog {
        let Some(post) = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO blog_posts(author_id,slug,source_lang,cover_url,dzen_draft,dzen_publish)
             VALUES($1,$2,'ru',nullif($3,''),$4::text='draft',$4::text='publish')
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(owner)
        .bind(&slug)
        .bind(cover)
        .bind(&rules.blog_dzen)
        .fetch_optional(&mut **tx)
        .await?
        else {
            return Ok(None);
        };
        sqlx::query("INSERT INTO blog_post_translations(post_id,lang,title,excerpt,content_html,content_source)
            VALUES($1,'ru',$2,$3,$4,$5)")
            .bind(post).bind(&d.title).bind(&d.excerpt).bind(html).bind(&d.content).execute(&mut **tx).await?;
        sqlx::query("INSERT INTO press_published(draft_id,post_id) VALUES($1,$2)")
            .bind(draft)
            .bind(post)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE editorial_plan SET post_id=$1,revision=revision+1 WHERE draft_id=$2 AND author_id=$3")
            .bind(post).bind(draft).bind(owner).execute(&mut **tx).await?;
        crate::services::editorial::enqueue(tx).await?;
        post
    } else {
        let Some(news)=sqlx::query_scalar::<_,Uuid>("INSERT INTO site_news(author_id,slug,title,excerpt,content_md,content_html,published_at,publish_tg,publish_max,publish_dzen_rss,cover_url,dzen_category,tags,publish_vk,dzen_publish,origin_letter)
     VALUES($1,$2,$3,$4,$5,$6,now(),$8,$9,$10,$7,'Технологии','{}',$11,$12,$13)
     ON CONFLICT DO NOTHING RETURNING id")
    .bind(owner).bind(&slug).bind(&d.title).bind(&d.excerpt).bind(&d.content).bind(html).bind(cover)
    .bind(rules.mail_tg).bind(rules.mail_max).bind(rules.mail_dzen!="off").bind(rules.mail_vk).bind(rules.mail_dzen=="publish").bind(id).fetch_optional(&mut **tx).await? else{return Ok(None)};
        sqlx::query("UPDATE editorial_plan SET archived=true WHERE draft_id=$1")
            .bind(draft)
            .execute(&mut **tx)
            .await?;
        news
    };
    ensure!(sqlx::query("UPDATE ai_blog_drafts SET status='published' WHERE id=$1 AND author_id=$2 AND status='ready'")
      .bind(draft).bind(owner).execute(&mut **tx).await?.rows_affected()==1,"stale draft");
    ensure!(sqlx::query("UPDATE editorial_letters SET
        released_news=CASE WHEN destination='news' THEN $2::uuid END,
        released_post=CASE WHEN destination='blog' THEN $2::uuid END,copy_revision=NULL,
        note=CASE WHEN $3 THEN 'Материал автоматически опубликован на сайте.' ELSE 'Материал опубликован на сайте через MAX.' END,
        confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL,max_due=CASE WHEN $3 THEN max_due END
        WHERE id=$1 AND draft_id=$4 AND released_news IS NULL AND released_post IS NULL")
        .bind(id).bind(published).bind(automatic).bind(draft).execute(&mut **tx).await?.rows_affected()==1,"stale letter");
    let graph = crate::services::autopublish::load_graph_cached(state).await?;
    crate::services::autopublish::enqueue_event(
        state,
        tx,
        &graph,
        crate::services::autopublish::EnqueueInput {
            source_kind: if blog { "blog" } else { "news" },
            source_id: published,
            category_slug: String::new(),
            title: d.title.clone(),
            excerpt: d.excerpt.clone(),
            canonical_url: state.config.primary_origin.join(&path)?.to_string(),
            cover_url: cover.to_owned(),
            tags: vec![],
            allow_telegram: if blog { rules.blog_tg } else { rules.mail_tg },
            allow_vk: if blog { rules.blog_vk } else { rules.mail_vk },
            allow_max: if blog { rules.blog_max } else { rules.mail_max },
            dedupe_suffix: String::new(),
        },
    )
    .await?;
    Ok(Some(path))
}

pub(super) async fn after(state: &AppState, path: &str) {
    state.cache.bump_content();
    state.cache.invalidate_all_admin_nav_counts();
    if crate::services::indexnow::enqueue_path(&state.db, false, path)
        .await
        .is_ok()
    {
        crate::services::indexnow::wake();
    }
}

pub(super) const REVIEW: &str = "Оставили черновик. Проверьте текст, обложку и настройки выпуска.";
pub(super) const WAIT: &str =
    "Готовим обложку. После проверки изображения материал выйдет автоматически.";
pub(super) const SENT: &str = "Материал автоматически опубликован на сайте.";

// The mailbox, letter and draft remain locked from revalidation through commit.
// Never grant release permissions to existing drafts, retries or manual edits.
pub(super) async fn try_copy(
    state: &AppState,
    tx: &mut Tx<'_>,
    id: Uuid,
) -> Result<(Option<String>, &'static str)> {
    let row=sqlx::query_as::<_,(Uuid,Uuid,Value,String,String,Vec<u8>,Json<MailOptions>,String,i64,i64,String)>(
    "SELECT l.owner_id,d.id,d.content,d.cover_url,l.art_state,l.encrypted,m.settings,l.copy_digest,
     ceil(extract(epoch FROM m.copy_since))::bigint,floor(extract(epoch FROM clock_timestamp()))::bigint,l.destination
     FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id AND l.copy_revision=m.revision
     JOIN users u ON u.id=l.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
     JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
     WHERE l.id=$1 AND l.status='done' AND d.status='ready' AND l.art_base=d.cover_url AND m.copy_since IS NOT NULL
       AND l.encrypted IS NOT NULL AND l.copy_digest IS NOT NULL AND l.released_news IS NULL AND l.released_post IS NULL
     FOR UPDATE OF l,d FOR SHARE OF m,u").bind(id).fetch_optional(&mut **tx).await?;
    if let Some((owner, draft, stored, cover, art, raw, Json(c), digest, since, now, kind)) = row
        && let Ok(clear) = ai_provider::unseal(&raw)
        && let Ok(v) = serde_json::from_str::<Value>(&clear)
        && super::inbox::destination(&v) == kind
        && eligible(&c, &v, Some(since), now) == Some(digest.as_str())
        && let Ok(d) = super::inbox::original(&v)
        && json!(d) == stored
    {
        if art == "pending" && c.covers && c.copy_missing == "generate" {
            sqlx::query("UPDATE editorial_letters SET note=$2 WHERE id=$1")
                .bind(id)
                .bind(WAIT)
                .execute(&mut **tx)
                .await?;
            return Ok((None, WAIT));
        }
        let allowed = if (art == "mail"
            || (art == "ready" && c.covers && c.copy_missing == "generate"))
            && let Some((image, "avif")) = crate::services::media::image_location(&cover)
        {
            sqlx::query("SELECT FROM media_images WHERE id=$1 AND uploaded_by=$2 AND extension='avif'
                AND width=1280 AND height=720 AND frame_count=1 AND size_bytes BETWEEN 1 AND 2097152 FOR SHARE")
                .bind(image).bind(owner).fetch_optional(&mut **tx).await?.is_some()
        } else {
            art.is_empty() && cover.is_empty() && c.copy_missing == "plain"
        };
        if allowed
            && let Some(path) = publish(state, tx, id, owner, draft, &d, &cover, true).await?
        {
            return Ok((Some(path), SENT));
        }
    }
    sqlx::query("UPDATE editorial_letters SET copy_revision=NULL,note=$2 WHERE id=$1 AND copy_revision IS NOT NULL")
        .bind(id).bind(REVIEW).execute(&mut **tx).await?;
    Ok((None, REVIEW))
}

#[test]
fn only_new_verified_copy_is_eligible() {
    let mut c = MailOptions {
        senders: "a@example.org".into(),
        enabled: true,
        automatic: true,
        ..Default::default()
    };
    let v = json!({"kind":"copy","sender":"a@example.org","subject":"Материал","signed_at":12,"received_at":13,"copy_digest":"a".repeat(64)});
    assert!(eligible(&c, &v, Some(10), 14).is_none());
    c.publish_copy = true;
    assert!(eligible(&c, &v, Some(10), 14).is_some());
    assert!(eligible(&c, &v, None, 14).is_none());
    for (field, val) in [
        ("signed_at", json!(9)),
        ("received_at", json!(9)),
        ("signed_at", Value::Null),
        ("signed_at", json!(500)),
        ("kind", json!("news")),
        ("error", json!("signature")),
        ("subject", json!("[Новость] Текст")),
        ("sender", json!("b@example.org")),
    ] {
        let mut bad = v.clone();
        bad[field] = val;
        assert!(eligible(&c, &bad, Some(10), 14).is_none(), "{field}");
    }
}
