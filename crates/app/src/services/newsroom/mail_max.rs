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
    let body = card(
        &state.config.primary_origin,
        id,
        draft,
        &data,
        &status,
        &note,
        &time,
        show,
    )?;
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
