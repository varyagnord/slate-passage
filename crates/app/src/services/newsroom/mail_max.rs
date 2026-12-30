use super::*;
use crate::services::{
    author_notifications::{MAX_API, build_http_client, open_token},
    messenger_buttons::{InlineButton, encode_keyboard_payload},
};

fn html(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn card(
    origin: &url::Url,
    id: Uuid,
    draft: Option<Uuid>,
    v: &Value,
    status: &str,
    note: &str,
    time: &str,
    show: bool,
) -> Result<Value> {
    let (heading, action) = match status {
        "done" => ("✅ Черновик готов", "Проверьте текст перед публикацией."),
        "waiting" => (
            "📨 Письмо получено",
            "Откройте письмо и подтвердите подготовку.",
        ),
        "failed" => ("⚠️ Нужна проверка", "Откройте письмо, чтобы разобраться."),
        "source" => ("📚 Источник добавлен", "Редакция учтёт ссылки при подборе."),
        _ => (
            "📨 Письмо получено",
            "Готовим черновик. Результат появится здесь.",
        ),
    };
    let format = match v["kind"].as_str() {
        Some("copy") => "Без правок",
        Some("news") => "Новость",
        Some("edit") => "Корректура",
        Some("guide") => "Инструкция",
        Some("review") => "Обзор",
        Some("article") => "Статья",
        Some("source") => "Источник",
        _ => "Автовыбор",
    };
    let mut text = format!("<b>{heading}</b>\nМир OpenCart · {time} МСК\n");
    if show && let Some(s) = v["subject"].as_str().filter(|s| !s.is_empty()) {
        text += &format!("\n<b>{}</b>\n", html(s))
    }
    let files = v["files"].as_array().map_or(0, Vec::len);
    let links = v["links"].as_array().map_or(0, Vec::len);
    text +=
        &format!("\n<b>Формат</b> · {format}\n📎 Вложений — {files}  ·  🔗 Ссылок — {links}\n\n");
    if !note.is_empty() {
        text += &format!("{}\n", html(note))
    }
    text += action;
    text += "\n<i>Автопубликации нет.</i>";
    let link = |label: &str, path: &str| -> Result<InlineButton> {
        Ok(InlineButton::Link {
            text: label.into(),
            url: origin.join(path)?.to_string(),
        })
    };
    let mut buttons = vec![];
    if let Some(d) = draft {
        buttons.push(vec![
            link("📝 Открыть черновик", &format!("/admin/blog?draft={d}"))?,
            link("Открыть как новость", &format!("/admin/news?letter={id}"))?,
        ]);
    }
    buttons.push(vec![
        link("Письмо", &format!("/admin/newsroom/mail?open={id}"))?,
        link("Входящие", "/admin/newsroom/mail")?,
    ]);
    Ok(json!({"text":text,"format":"html","attachments":encode_keyboard_payload("max",&buttons)}))
}

async fn deliver(state: &AppState, id: Uuid) -> Result<(String, i64)> {
    let (secret,target,old_target,mid,raw,status,note,draft,time,show)=sqlx::query_as::<_,(Vec<u8>,i64,Option<i64>,Option<String>,Vec<u8>,String,String,Option<Uuid>,String,bool)>(
 "SELECT a.token_cipher,p.max_user_id,l.max_target,l.max_mid,l.encrypted,l.status,l.note,l.draft_id,
 to_char(l.created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),coalesce((m.settings->>'show_subject')::bool,false)
 FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
 JOIN users u ON u.id=m.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
 JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at IS NOT NULL AND p.max_user_id>0
 JOIN author_notify_channels a ON a.provider='max' AND a.enabled AND a.token_cipher IS NOT NULL
 WHERE l.id=$1 AND m.settings->>'max_enabled'='true' AND m.settings->>'enabled'='true'")
 .bind(id).fetch_one(&state.db).await?;
    let data = serde_json::from_str(&ai_provider::unseal(&raw)?)?;
    let mut body = card(
        &state.config.primary_origin,
        id,
        draft,
        &data,
        &status,
        &note,
        &time,
        show,
    )?;
    if status=="done" && draft.is_some() && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id WHERE l.id=$1 AND d.status='ready' AND m.settings->>'max_publish'='true')").bind(id).fetch_one(&state.db).await? {
        body["attachments"][0]["payload"]["buttons"].as_array_mut().ok_or_else(||anyhow::anyhow!("keyboard"))?.insert(0,json!([{"type":"callback","text":"Опубликовать на сайте","payload":format!("letter:read:{id}"),"intent":"positive"}]));
    }
    let token = open_token("max", &secret)?;
    let client = build_http_client(state, "max").await?;
    let url = format!("{MAX_API}/messages");
    let mid = mid.filter(|_| old_target == Some(target));
    let req = match &mid {
        Some(m) => client.put(&url).query(&[("message_id", m)]),
        None => client.post(&url).query(&[("user_id", target)]),
    };
    let response = req
        .header("Authorization", token)
        .json(&body)
        .send()
        .await?;
    ensure!(response.status().is_success(), "max");
    let result: Value = response.json().await?;
    if let Some(m) = mid {
        ensure!(result["success"] == true, "edit");
        return Ok((m, target));
    }
    Ok((
        result
            .pointer("/message/body/mid")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("mid"))?
            .to_owned(),
        target,
    ))
}
async fn tick(state: &AppState) -> Result<()> {
    let Some((id,attempt,version))=sqlx::query_as::<_,(Uuid,i16,String)>(
 "UPDATE editorial_letters SET max_attempts=max_attempts+1,max_due=now()+interval '60 seconds'
 WHERE id=(SELECT id FROM editorial_letters WHERE max_due<=now() AND max_attempts<4 ORDER BY max_due LIMIT 1 FOR UPDATE SKIP LOCKED)
 RETURNING id,max_attempts,status").fetch_optional(&state.db).await? else{return Ok(())};
    match deliver(state, id).await {
        Ok((mid, target)) => {
            sqlx::query("UPDATE editorial_letters SET max_mid=$2,max_target=$3,max_error=false,max_due=CASE WHEN status=$4 OR status='running' AND $4='queued' THEN NULL ELSE now() END WHERE id=$1").bind(id).bind(mid).bind(target).bind(version).execute(&state.db).await?;
        }
        Err(_) => {
            sqlx::query("UPDATE editorial_letters SET max_error=true,max_due=CASE WHEN max_attempts>=4 THEN NULL ELSE now()+make_interval(secs=>$2) END WHERE id=$1 AND max_attempts=$3").bind(id).bind(15.*f64::from(attempt).powi(2)).bind(attempt).execute(&state.db).await?;
        }
    }
    Ok(())
}
pub(super) async fn worker(state: &AppState) {
    loop {
        if tick(state).await.is_err() {
            tracing::warn!("mail notification queue unavailable")
        }
        sleep(Duration::from_secs(3)).await;
    }
}
#[test]
fn card_is_private_and_never_publishes() {
    let data = json!({"subject":"<b>Новость</b> & срок","body":"Нельзя передавать","files":[{"name":"внутреннее"}]});
    for show in [false, true] {
        let result = card(
            &"https://miropencart.ru".parse().unwrap(),
            Uuid::now_v7(),
            Some(Uuid::now_v7()),
            &data,
            "done",
            "",
            "10:12",
            show,
        )
        .unwrap();
        let text = result.to_string();
        assert_eq!(text.contains("&lt;b&gt;Новость"), show);
        assert!(
            !text.contains("Нельзя")
                && !text.contains("внутреннее")
                && !text.contains("publish")
                && !text.contains("callback")
        );
        assert_eq!(
            result["attachments"][0]["payload"]["buttons"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}

use crate::services::messenger_buttons::IncomingCallback;

fn command(cb: &IncomingCallback, body: &Value) -> Result<(String, Uuid, i64)> {
    ensure!(
        body["message"]["recipient"]["chat_type"] == "dialog"
            && body["message"]["recipient"]["chat_id"].as_i64() == Some(cb.chat_id)
            && body["callback"]["user"]["is_bot"] != true,
        "private"
    );
    let sender = body["callback"]["user"]["user_id"]
        .as_i64()
        .filter(|x| *x > 0)
        .ok_or_else(|| anyhow::anyhow!("user"))?;
    let Some(("letter", action, key)) = cb
        .payload
        .split_once(':')
        .and_then(|(a, b)| b.split_once(':').map(|(x, y)| (a, x, y)))
    else {
        anyhow::bail!("payload")
    };
    ensure!(matches!(action, "read" | "send" | "cancel"), "action");
    Ok((action.into(), key.parse()?, sender))
}

async fn decide(
    state: &AppState,
    cb: &IncomingCallback,
    body: &Value,
) -> Result<(String, Vec<Vec<InlineButton>>)> {
    let (action, key, sender) = command(cb, body)?;
    let mut tx = state.db.begin().await?;
    let (id,owner,draft,sqlx::types::Json(d),cover,revision,valid)=sqlx::query_as::<_,(Uuid,Uuid,Uuid,sqlx::types::Json<DraftContent>,String,Vec<u8>,bool)>(
    "SELECT l.id,l.owner_id,d.id,d.content,d.cover_url,h.rev,
       coalesce(l.confirm_until>clock_timestamp() AND l.confirm_revision=h.rev,false)
     FROM editorial_letters l JOIN editorial_mailbox m ON m.owner_id=l.owner_id
     JOIN ai_blog_drafts d ON d.id=l.draft_id AND d.author_id=l.owner_id
     JOIN users u ON u.id=l.owner_id AND u.role_code='superadmin' AND NOT u.is_anonymized
     JOIN author_notification_prefs p ON p.seller_id=u.id AND p.max_enabled AND p.max_linked_at IS NOT NULL
     CROSS JOIN LATERAL (SELECT sha256(convert_to(jsonb_build_array(d.id,d.content,d.cover_url,m.revision,p.max_linked_at)::text,'UTF8')) rev) h
     WHERE (($1 AND l.id=$2) OR (NOT $1 AND l.confirm_id=$2)) AND l.max_mid=$3
       AND p.max_chat_id=$4 AND p.max_user_id=$5 AND l.max_target=$5
       AND l.status='done' AND d.status='ready' AND m.settings->>'enabled'='true'
       AND m.settings->>'max_enabled'='true' AND m.settings->>'max_publish'='true'
       AND NOT EXISTS(SELECT FROM site_news n WHERE n.slug='news-'||replace(l.id::text,'-',''))
     FOR UPDATE OF l,d FOR SHARE OF p,u,m")
    .bind(action=="read").bind(key).bind(cb.message_id.as_deref()).bind(cb.chat_id).bind(sender).fetch_one(&mut *tx).await?;
    ensure!(d.valid() && cover.len() <= 400, "invalid");
    let slug = format!("news-{}", id.simple());
    let link = |text: &str, path: String| -> Result<InlineButton> {
        Ok(InlineButton::Link {
            text: text.into(),
            url: state.config.primary_origin.join(&path)?.into(),
        })
    };
    let button = |label: &str, action: &str, id: Uuid| InlineButton::Callback {
        text: label.into(),
        payload: format!("letter:{action}:{id}"),
        intent: "default",
    };
    if action == "read" {
        let nonce:Uuid=sqlx::query_scalar("UPDATE editorial_letters SET confirm_id=gen_random_uuid(),confirm_until=now()+interval '2 minutes',confirm_revision=$2 WHERE id=$1 RETURNING confirm_id").bind(id).bind(revision).fetch_one(&mut *tx).await?;
        let image = if cover.is_empty() {
            "Без обложки"
        } else {
            "С обложкой"
        };
        let full = format!("{}\n\n{}\n\n{}", d.title, d.excerpt, d.content);
        let text = if full.chars().count() > 3600 {
            format!(
                "{}…\n\nПоказано начало. Полный текст по ссылке.",
                full.chars().take(3500).collect::<String>()
            )
        } else {
            full
        };
        tx.commit().await?;
        return Ok((
            format!(
                "Выпустить в новостях сайта? {image} · без соцсетей.\nПодтверждение действует 2 минуты.\n\n{text}"
            ),
            vec![
                vec![link("Полный текст", format!("/admin/news?letter={id}"))?],
                vec![
                    button("Подтверждаю выпуск", "send", nonce),
                    button("Отмена", "cancel", nonce),
                ],
                vec![button("Обновить просмотр", "read", id)],
            ],
        ));
    }
    sqlx::query("UPDATE editorial_letters SET confirm_id=NULL,confirm_until=NULL,confirm_revision=NULL WHERE id=$1").bind(id).execute(&mut *tx).await?;
    if action == "cancel" || !valid {
        tx.commit().await?;
        let msg = if action == "cancel" {
            "Выпуск отменён."
        } else {
            "Время вышло или текст изменился. Проверьте его снова."
        };
        return Ok((
            format!("{msg}\n{}\nЧерновик сохранён.", d.title),
            vec![
                vec![button("Опубликовать на сайте", "read", id)],
                vec![link(
                    "Открыть черновик",
                    format!("/admin/blog?draft={draft}"),
                )?],
            ],
        ));
    }
    let html = crate::routes::media::clean_editor_html(&crate::routes::news::markdown(&d.content));
    ensure!(!html.trim().is_empty(), "empty");
    sqlx::query("INSERT INTO site_news(author_id,slug,title,excerpt,content_md,content_html,published_at,publish_tg,publish_max,publish_dzen_rss,cover_url,dzen_category,tags,publish_vk)
     VALUES($1,$2,$3,$4,$5,$6,now(),false,false,false,$7,'Технологии','{}',false)")
    .bind(owner).bind(&slug).bind(&d.title).bind(&d.excerpt).bind(&d.content).bind(html).bind(cover).execute(&mut *tx).await?;
    sqlx::query("UPDATE ai_blog_drafts SET status='published' WHERE id=$1")
        .bind(draft)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE editorial_plan SET archived=true WHERE draft_id=$1")
        .bind(draft)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE editorial_letters SET note='Новость опубликована на сайте через MAX.',max_due=NULL WHERE id=$1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    state.cache.bump_content();
    let path = format!("/news/{slug}");
    if crate::services::indexnow::enqueue_path(&state.db, false, &path)
        .await
        .is_ok()
    {
        crate::services::indexnow::wake();
    }
    Ok((
        format!("✅ Опубликовано на сайте\n{}", d.title),
        vec![vec![link("Читать новость", path)?]],
    ))
}

pub(crate) async fn callback(state: &AppState, token: &str, cb: &IncomingCallback, body: &Value) {
    let result = decide(state, cb, body).await;
    let (toast, text, buttons) = match &result {
        Ok((text, buttons)) => ("Готово", Some(text.as_str()), Some(buttons)),
        Err(_) => {
            tracing::warn!("MAX editorial action unavailable");
            (
                "Действие недоступно. Проверьте статус черновика.",
                None,
                None,
            )
        }
    };
    let _ = crate::services::messenger_buttons::answer_and_update_card(
        state,
        "max",
        token,
        &cb.callback_id,
        cb.chat_id,
        cb.message_id.as_deref(),
        toast,
        text,
        buttons,
    )
    .await;
}
#[test]
fn private_callbacks_only() {
    let mut body = json!({"message":{"recipient":{"chat_type":"dialog","chat_id":3}},"callback":{"user":{"user_id":4}}});
    let mut cb = IncomingCallback {
        callback_id: "a".into(),
        chat_id: 3,
        message_id: Some("mid".into()),
        payload: format!("letter:read:{}", Uuid::now_v7()),
    };
    assert_eq!(command(&cb, &body).unwrap().2, 4);
    cb.payload = cb.payload.replace("read", "publish");
    assert!(command(&cb, &body).is_err());
    cb.payload = cb.payload.replace("publish", "send");
    body["message"]["recipient"]["chat_type"] = json!("chat");
    assert!(command(&cb, &body).is_err());
}
