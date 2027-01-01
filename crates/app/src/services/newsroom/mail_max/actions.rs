//! Changes to a single ready letter. Button nonces and prompt expiry are
//! persisted so another worker or a process restart cannot replay a change.
use super::*;
use crate::services::media;

pub(super) enum Action<'a> {
    Ask,
    Cancel,
    Redraw,
    Restore,
    Edit {
        instruction: &'a str,
        event: &'a str,
        sent: i64,
    },
}

fn normalize(text: &str) -> Option<String> {
    if text.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return None;
    }
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() || line.chars().count() > 897 || line.starts_with('/') {
        return None;
    }
    if line.chars().count() < 8 {
        line = format!("Измени изображение. {line}")
    }
    Some(line)
}

// The input always comes from a selected, owned media record. A message
// contains only the requested change, never a path for the worker to fetch.
async fn source(
    state: &AppState,
    nonce: Uuid,
    sender: i64,
    restore: bool,
) -> Result<(String, Vec<u8>)> {
    let path: String = sqlx::query_scalar(
        "SELECT ref.path FROM editorial_letters l
       CROSS JOIN LATERAL (SELECT CASE WHEN $3 THEN l.art_previous ELSE l.art_base END AS path) ref
       JOIN media_images i ON i.id=substring(ref.path from '^/media/images/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})[.]avif$')::uuid
       WHERE l.art_nonce=$1 AND l.status='done' AND l.max_target=$2
         AND i.uploaded_by=l.owner_id AND i.extension='avif' AND i.width=1280 AND i.height=720
         AND i.frame_count=1 AND i.size_bytes <= 2097152",
    )
    .bind(nonce)
    .bind(sender)
    .bind(restore)
    .fetch_one(&state.db)
    .await?;
    let Some((id, "avif")) = media::image_location(&path) else {
        anyhow::bail!("cover")
    };
    let bytes = media::read_media_source(state, &format!("{id}.avif")).await?;
    ensure!(
        (100..=2097152).contains(&bytes.len()) && bytes.get(4..12) == Some(b"ftypavif"),
        "cover bytes"
    );
    Ok((path, bytes))
}

pub(super) async fn change(
    state: &AppState,
    key: Uuid,
    mid: &str,
    chat: i64,
    sender: i64,
    action: Action<'_>,
) -> Result<&'static str> {
    let restore = matches!(action, Action::Restore);
    let source = if restore || matches!(action, Action::Edit { .. }) {
        Some(timeout(Duration::from_secs(3), source(state, key, sender, restore)).await??)
    } else {
        None
    };
    let mut tx = state.db.begin().await?;
    // Serialize opening prompts on different cards for the same mailbox.
    if matches!(action, Action::Ask) {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(sender)
            .execute(&mut *tx)
            .await?;
    }
    let (id,owner,draft,title,base,previous,armed,can_draw,minutes,steps)=
    sqlx::query_as::<_,(Uuid,Uuid,Uuid,String,String,String,bool,bool,i32,i32)>(
    "SELECT l.id,l.owner_id,d.id,d.content->>'title',l.art_base,l.art_previous,
        coalesce(l.art_until>clock_timestamp() AND p.max_linked_at<=l.art_asked,false),
        coalesce(m.settings->>'covers','true')='true' AND coalesce((SELECT config->>'covers' FROM newsroom),'true')='true',
        coalesce((m.settings->>'max_edit_minutes')::int,10),coalesce((m.settings->>'max_edit_steps')::int,40)
     FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
     JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
     JOIN users u ON u.id=l.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
     JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at IS NOT NULL
     WHERE l.art_nonce=$1 AND l.max_mid=$2 AND p.max_chat_id=$3 AND p.max_user_id=$4 AND l.max_target=$4
       AND l.status='done' AND d.status='ready' AND l.released_post IS NULL AND l.released_news IS NULL AND l.copy_revision IS NULL AND l.encrypted IS NOT NULL
       AND l.art_state NOT IN ('pending','manual') AND l.art_base=d.cover_url
       AND m.settings->>'enabled'='true' AND m.settings->>'max_enabled'='true'
       AND coalesce(m.settings->>'max_cover','true')='true' AND coalesce(m.settings->>'max_result','true')='true'
       AND NOT EXISTS(SELECT FROM site_news n WHERE n.origin_letter=l.id OR n.slug='news-'||replace(l.id::text,'-',''))
     FOR UPDATE OF l,d FOR SHARE OF p,u,m")
    .bind(key).bind(mid).bind(chat).bind(sender).fetch_one(&mut *tx).await?;
    let feedback = match action {
        Action::Ask => {
            ensure!(can_draw && !base.is_empty() && !armed, "disabled");
            sqlx::query("UPDATE editorial_letters SET art_asked=NULL,art_until=NULL,art_nonce=gen_random_uuid(),
              max_due=now(),max_attempts=0 WHERE owner_id=$1 AND art_until IS NOT NULL AND id<>$2")
              .bind(owner).bind(id).execute(&mut *tx).await?;
            sqlx::query("UPDATE editorial_letters SET art_asked=now(),art_until=now()+make_interval(mins=>$2) WHERE id=$1")
              .bind(id).bind(minutes.clamp(1,60)).execute(&mut *tx).await?;
            "Напишите одним сообщением, что изменить на обложке."
        }
        Action::Cancel => {
            ensure!(armed, "no active prompt");
            sqlx::query("UPDATE editorial_letters SET art_asked=NULL,art_until=NULL WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            "Обложку оставили без изменений."
        }
        Action::Restore => {
            let (path, bytes) = source.ok_or_else(|| anyhow::anyhow!("source"))?;
            ensure!(
                path == previous && !base.is_empty() && base != previous && !armed,
                "no previous"
            );
            let job = store_job(&mut tx, draft, "[удалено]", Some(bytes), true).await?;
            sqlx::query("UPDATE ai_blog_drafts SET cover_url=$2 WHERE id=$1")
                .bind(draft)
                .bind(&previous)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE editorial_letters SET art_base=art_previous,art_previous=art_base,
              art_reverted=NOT art_reverted,art_state='ready',art_job=$2,max_photo=NULL,art_asked=NULL,art_until=NULL WHERE id=$1")
              .bind(id).bind(job).execute(&mut *tx).await?;
            "Обложка восстановлена. Оба варианта сохранены."
        }
        Action::Redraw | Action::Edit { .. } => {
            ensure!(can_draw, "disabled");
            let (prompt, bytes) = if let Action::Edit {
                instruction,
                event,
                sent,
            } = action
            {
                ensure!(armed, "expired");
                let (path, bytes) = source.ok_or_else(|| anyhow::anyhow!("source"))?;
                ensure!(path == base && matches!(steps, 4 | 8 | 40), "input");
                let text = normalize(instruction).ok_or_else(|| anyhow::anyhow!("text"))?;
                ensure!(sqlx::query("UPDATE editorial_letters SET art_last_mid=$2 WHERE id=$1
                  AND art_last_mid IS DISTINCT FROM $2 AND art_until>clock_timestamp()
                  AND $3 BETWEEN floor(extract(epoch FROM art_asked)*1000)::bigint AND floor(extract(epoch FROM clock_timestamp())*1000)::bigint+5000")
                    .bind(id).bind(event).bind(sent).execute(&mut *tx).await?.rows_affected()==1,"stale reply");
                (format!("{steps} {text}"), Some(bytes))
            } else {
                ensure!(base.is_empty() || armed, "request expired");
                (blog_drafts::cover_scene(&title), None)
            };
            let job = store_job(&mut tx, draft, &prompt, bytes, false).await?;
            sqlx::query("UPDATE editorial_letters SET art_job=$2,art_state='pending',art_asked=NULL,art_until=NULL WHERE id=$1")
                .bind(id).bind(job).execute(&mut *tx).await?;
            "Готовим обложку. Она появится в этом сообщении."
        }
    };
    sqlx::query("UPDATE editorial_letters SET art_nonce=gen_random_uuid(),confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL,
      max_attempts=0,max_due=now(),max_error=false WHERE id=$1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(feedback)
}

// RED treats a pending job with an input image as an edit. On restore the
// job is already complete and no GPU slot is requested.
async fn store_job(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    draft: Uuid,
    prompt: &str,
    bytes: Option<Vec<u8>>,
    finished: bool,
) -> Result<Uuid> {
    Ok(sqlx::query_scalar("INSERT INTO blog_art(draft,prompt,image,finished)
      VALUES($1,$2,$3,CASE WHEN $4 THEN now() END)
      ON CONFLICT(draft) DO UPDATE SET job=excluded.job,prompt=excluded.prompt,queued=now(),
        until_at=now(),lease=null,attempts=0,image=excluded.image,finished=excluded.finished
      WHERE blog_art.finished IS NOT NULL OR (blog_art.attempts=3 AND blog_art.until_at<now()) OR blog_art.queued<now()-interval '65 minutes'
      RETURNING job").bind(draft).bind(prompt).bind(bytes).bind(finished).fetch_one(&mut **tx).await?)
}

pub(super) async fn expire(state: &AppState) -> Result<()> {
    sqlx::query("UPDATE editorial_letters l SET art_asked=NULL,art_until=NULL,art_nonce=gen_random_uuid(),
        max_attempts=0,max_due=CASE WHEN encrypted IS NOT NULL AND l.status='done' AND m.settings->>'max_enabled'='true'
        AND m.settings->>'enabled'='true' THEN now() END FROM editorial_mailbox m
        WHERE l.owner_id=m.owner_id AND l.art_until IS NOT NULL AND l.art_until<=now()")
        .execute(&state.db).await?;
    Ok(())
}

struct Incoming<'a> {
    sender: i64,
    chat: i64,
    event: &'a str,
    sent: i64,
    reply: Option<&'a str>,
    text: &'a str,
}
fn incoming(body: &Value) -> Option<Incoming<'_>> {
    let m = &body["message"];
    if body["update_type"] != "message_created"
        || m["sender"]["is_bot"] == true
        || m["recipient"]["chat_type"] != "dialog"
    {
        return None;
    }
    let reply = if m["link"].is_null() {
        None
    } else if m["link"]["type"] == "reply" {
        Some(
            m["link"]["message"]["mid"]
                .as_str()
                .or_else(|| m["link"]["mid"].as_str())?
                .trim(),
        )
    } else {
        return None;
    };
    let text = m["body"]["text"].as_str().unwrap_or_default().trim();
    if text.starts_with("/start") {
        return None;
    }
    Some(Incoming {
        sender: m["sender"]["user_id"].as_i64().filter(|s| *s > 0)?,
        chat: m["recipient"]["chat_id"].as_i64()?,
        event: m["body"]["mid"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)?,
        sent: m["timestamp"]
            .as_i64()
            .or_else(|| body["timestamp"].as_i64())?,
        reply,
        text: if m["body"]["attachments"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            ""
        } else {
            text
        },
    })
}

// A quoted reply to any other card must continue down the normal DM path.
pub(crate) async fn instruction(
    state: &AppState,
    body: &Value,
) -> Result<Option<(i64, &'static str)>> {
    let Some(Incoming {
        sender,
        chat,
        event,
        sent,
        reply,
        text,
    }) = incoming(body)
    else {
        return Ok(None);
    };
    let row=sqlx::query_as::<_,(Uuid,String,bool,bool)>(
        "SELECT l.art_nonce,l.max_mid,l.art_last_mid IS NOT DISTINCT FROM $3,
         coalesce(l.art_until>clock_timestamp() AND $5 BETWEEN floor(extract(epoch FROM l.art_asked)*1000)::bigint
           AND floor(extract(epoch FROM clock_timestamp())*1000)::bigint+5000,false)
         FROM editorial_letters l JOIN author_notification_prefs p ON p.seller_id=l.owner_id
         WHERE l.max_target=$1 AND p.max_user_id=$1 AND p.max_chat_id=$2 AND p.max_enabled
         AND l.max_mid IS NOT NULL AND (l.art_last_mid=$3 OR l.max_mid=$4 OR ($4 IS NULL AND l.art_until IS NOT NULL))
         ORDER BY (l.art_last_mid IS NOT DISTINCT FROM $3) DESC LIMIT 1")
      .bind(sender).bind(chat).bind(event).bind(reply).bind(sent).fetch_optional(&state.db).await?;
    let Some((nonce, mid, duplicate, active)) = row else {
        return Ok(None);
    };
    if duplicate {
        return Ok(Some((chat, "")));
    }
    if !active {
        return Ok(Some((
            chat,
            "Нажмите «Изменить обложку» у нужного черновика и отправьте пожелание ещё раз.",
        )));
    }
    let action = if matches!(text.to_lowercase().as_str(), "отмена" | "/cancel") {
        Action::Cancel
    } else if normalize(text).is_some() {
        Action::Edit {
            instruction: text,
            event,
            sent,
        }
    } else {
        return Ok(Some((
            chat,
            "Напишите пожелание текстом без вложений, до 897 символов. Для выхода нажмите «Отмена».",
        )));
    };
    match change(state, nonce, &mid, chat, sender, action).await {
        Ok(_) => Ok(Some((chat, ""))),
        Err(_) => Ok(Some((
            chat,
            "Правка не принята. Проверьте текущую обложку в карточке и повторите попытку.",
        ))),
    }
}

#[test]
fn accepts_only_personal_cover_notes() {
    let mut body = json!({"update_type":"message_created","timestamp":123,"message":{"sender":{"user_id":4},"recipient":{"chat_type":"dialog","chat_id":3},"body":{"text":"  Синий\n  фургон ","mid":"note"}}});
    let msg = incoming(&body).unwrap();
    assert_eq!(normalize(msg.text).unwrap(), "Синий фургон");
    assert_eq!(msg.reply, None);
    body["message"]["link"] = json!({"type":"reply","message":{"mid":"card"}});
    assert_eq!(incoming(&body).unwrap().reply, Some("card"));
    body["message"]["link"] = json!({"type":"forward"});
    assert!(incoming(&body).is_none());
    body["message"]["link"] = Value::Null;
    body["message"]["sender"]["is_bot"] = json!(true);
    assert!(incoming(&body).is_none());
    body["message"]["sender"]["is_bot"] = json!(false);
    body["message"]["recipient"]["chat_type"] = json!("chat");
    assert!(incoming(&body).is_none());
    assert!(normalize(&"я".repeat(897)).is_some());
    for invalid in ["/start code", " \t ", "\0", &"я".repeat(898)] {
        assert!(normalize(invalid).is_none())
    }
}
