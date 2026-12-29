use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::AppError,
    services::{auth::issue_token, media, oauth_secret, signature_crypto::sha256},
    state::AppState,
};
use axum::{
    Form, Json,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::Redirect,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

const MAX_API: &str = "https://platform-api2.max.ru";
const TG_API: &str = "https://api.telegram.org";
fn bad(message: &str) -> AppError {
    AppError::BadRequest(message.into())
}
fn purpose(p: &str) -> String {
    format!("chat-bridge/{p}")
}
fn provider(p: &str) -> Result<(), AppError> {
    if matches!(p, "telegram" | "max") {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}
fn open_token(p: &str, bytes: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(oauth_secret::open(bytes, &purpose(p))?)?)
}

async fn client(s: &AppState, p: &str) -> anyhow::Result<reqwest::Client> {
    crate::services::author_notifications::build_http_client(s, p).await
}

#[derive(Deserialize)]
pub struct Settings {
    destination: String,
    token: Option<String>,
    action: String,
    generation: Uuid,
}

pub async fn configure(
    State(s): State<AppState>,
    Path(p): Path<String>,
    Extension(actor): Extension<AdminSession>,
    h: HeaderMap,
    Form(f): Form<Settings>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    provider(&p)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }
    let destination = f.destination.trim();
    if destination.len() > 180 || destination.chars().any(char::is_control) {
        return Err(bad("Проверьте адрес группы."));
    }
    let old: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT token_cipher FROM chat_bridge_channels WHERE provider=$1 AND generation=$2",
    )
    .bind(&p)
    .bind(f.generation)
    .fetch_optional(&s.db)
    .await?
    .ok_or(AppError::EditConflict)?;
    let secret = f.token.as_deref().unwrap_or("").trim();
    let sealed = if secret.is_empty() {
        old
    } else {
        if !(15..=512).contains(&secret.len())
            || !secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
        {
            return Err(bad("Проверьте токен бота."));
        }
        Some(oauth_secret::seal(secret.as_bytes(), &purpose(&p))?)
    };
    let next = Uuid::now_v7();
    let ticket = issue_token()?;
    let connect = match f.action.as_str() {
        "connect" => true,
        "draft" => false,
        _ => return Err(bad("Выберите действие.")),
    };
    let mut group = None;
    let mut api = None;
    if connect {
        if s.config.primary_origin.scheme() != "https" {
            return Err(bad("Для вебхука требуется HTTPS."));
        }
        let token = open_token(
            &p,
            sealed
                .as_deref()
                .ok_or_else(|| bad("Введите токен бота."))?,
        )?;
        let http = client(&s, &p).await?;
        let result = if p == "telegram" {
            let address = destination
                .strip_prefix("https://t.me/")
                .map(|v| format!("@{v}"))
                .unwrap_or_else(|| destination.to_owned());
            http.post(format!("{TG_API}/bot{token}/getChat"))
                .json(&json!({"chat_id":address}))
        } else {
            let id = destination
                .parse::<i64>()
                .map_err(|_| bad("Введите числовой ID группы MAX."))?;
            http.get(format!("{MAX_API}/chats/{id}"))
                .header("Authorization", &token)
        }
        .send()
        .await
        .map_err(|_| bad("Бот не смог связаться с мессенджером."))?
        .json::<Value>()
        .await
        .map_err(|_| bad("Мессенджер не вернул данные о группе."))?;
        let chat = if p == "telegram" {
            &result["result"]
        } else {
            &result
        };
        if !matches!(chat["type"].as_str(), Some("group" | "supergroup" | "chat")) {
            return Err(bad(
                "Добавьте бота в групповую беседу и проверьте её адрес.",
            ));
        }
        group = Some(
            chat[if p == "telegram" { "id" } else { "chat_id" }]
                .as_i64()
                .ok_or_else(|| bad("У группы отсутствует ID."))?,
        );
        api = Some((http, token));
    }
    let changed=sqlx::query("UPDATE chat_bridge_channels SET destination=$2,token_cipher=$3,enabled=false,group_id=$4,generation=$5,webhook_hash=$6 WHERE provider=$1 AND generation=$7")
        .bind(&p).bind(destination).bind(sealed).bind(group).bind(next).bind(sha256(ticket.as_bytes())).bind(f.generation).execute(&s.db).await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::EditConflict);
    }
    if let Some((http, token)) = api {
        let url = s
            .config
            .primary_origin
            .join(&format!("/webhooks/community/{p}"))
            .map_err(anyhow::Error::from)?;
        let result = if p == "telegram" {
            http.post(format!("{TG_API}/bot{token}/setWebhook")).json(
                &json!({"url":url.as_str(),"secret_token":ticket,"allowed_updates":["message"]}),
            )
        } else {
            http.post(format!("{MAX_API}/subscriptions"))
                .header("Authorization", token)
                .json(
                    &json!({"url":url.as_str(),"secret":ticket,"update_types":["message_created"]}),
                )
        }
        .send()
        .await
        .map_err(|_| bad("Не удалось зарегистрировать вебхук. Настройки сохранены."))?
        .json::<Value>()
        .await
        .map_err(|_| bad("Мессенджер не подтвердил вебхук."))?;
        if result[if p == "telegram" { "ok" } else { "success" }] != true {
            return Err(bad("Мессенджер отклонил регистрацию вебхука."));
        }
        sqlx::query(
            "UPDATE chat_bridge_channels SET enabled=true WHERE provider=$1 AND generation=$2",
        )
        .bind(p)
        .bind(next)
        .execute(&s.db)
        .await?;
    }
    Ok(Redirect::to("/admin/chat#messengers"))
}

#[derive(Serialize, Deserialize)]
struct Message {
    author: String,
    body: String,
    photo: Option<String>,
}
fn incoming(p: &str, body: &Value) -> Option<(i64, String, Message)> {
    let (group, mid, author, text, photo) = if p == "telegram" {
        let v = &body["message"];
        if v["from"]["is_bot"] != false
            || v["has_protected_content"] == true
            || !matches!(v["chat"]["type"].as_str(), Some("group" | "supergroup"))
        {
            return None;
        }
        (
            v["chat"]["id"].as_i64()?,
            v["message_id"].as_i64()?.to_string(),
            v["from"]["first_name"].as_str()?,
            v["text"].as_str().or(v["caption"].as_str()),
            v["photo"]
                .as_array()
                .and_then(|a| a.last())
                .and_then(|m| m["file_id"].as_str()),
        )
    } else {
        let v = &body["message"];
        if body["update_type"] != "message_created"
            || v["sender"]["is_bot"] != false
            || v["recipient"]["chat_type"] != "chat"
        {
            return None;
        }
        (
            v["recipient"]["chat_id"].as_i64()?,
            v["body"]["mid"].as_str()?.to_owned(),
            v["sender"]["name"]
                .as_str()
                .or(v["sender"]["first_name"].as_str())?,
            v["body"]["text"].as_str(),
            v["body"]["attachments"]
                .as_array()
                .and_then(|a| a.iter().find(|f| f["type"] == "image"))
                .and_then(|m| m["payload"]["url"].as_str()),
        )
    };
    let text = text.unwrap_or("").trim();
    if mid.len() > 180
        || text.chars().count() > 4000
        || text.starts_with('/')
        || text.is_empty() && photo.is_none()
        || photo.is_some_and(|s| s.len() > 4096)
    {
        return None;
    }
    let author: String = author
        .trim()
        .chars()
        .filter(|v| !v.is_control())
        .take(100)
        .collect();
    if author.is_empty() {
        return None;
    }
    Some((
        group,
        mid,
        Message {
            author,
            body: text.into(),
            photo: photo.map(str::to_owned),
        },
    ))
}

pub async fn receive(
    State(s): State<AppState>,
    Path(p): Path<String>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<StatusCode, AppError> {
    provider(&p)?;
    let row:Option<(i64,String,Uuid)>=sqlx::query_as("SELECT group_id,webhook_hash,generation FROM chat_bridge_channels WHERE provider=$1 AND enabled")
        .bind(&p).fetch_optional(&s.db).await?;
    let Some((id, digest, generation)) = row else {
        return Err(AppError::NotFound);
    };
    let key = if p == "telegram" {
        "x-telegram-bot-api-secret-token"
    } else {
        "x-max-bot-api-secret"
    };
    let supplied = h.get(key).ok_or(AppError::Forbidden)?.as_bytes();
    if !bool::from(sha256(supplied).as_bytes().ct_eq(digest.as_bytes())) {
        return Err(AppError::Forbidden);
    }
    if let Some((group, remote, m)) = incoming(&p, &body)
        && group == id
    {
        let data = oauth_secret::seal(
            &serde_json::to_vec(&m).map_err(anyhow::Error::from)?,
            &purpose(&p),
        )?;
        sqlx::query("INSERT INTO chat_bridge_inbox(provider,generation,group_id,remote_id,payload,chat_generation)
            SELECT provider,generation,group_id,$3,$4,(SELECT generation FROM homepage_chat_generation) FROM chat_bridge_channels WHERE provider=$1 AND generation=$2 AND enabled
             AND EXISTS(SELECT FROM site_settings WHERE key='community_chat_enabled' AND value='true') ON CONFLICT DO NOTHING")
            .bind(p).bind(generation).bind(remote).bind(data).execute(&s.db).await?;
    }
    Ok(StatusCode::OK)
}

async fn picture(s: &AppState, p: &str, token: &str, reference: &str) -> anyhow::Result<String> {
    let http = client(s, p).await?;
    let url = if p == "telegram" {
        let v: Value = http
            .post(format!("{TG_API}/bot{token}/getFile"))
            .json(&json!({"file_id":reference}))
            .send()
            .await?
            .json()
            .await?;
        let path = v["result"]["file_path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing file"))?;
        anyhow::ensure!(
            path.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-._".contains(&b))
                && !path.contains(".."),
            "Invalid file path"
        );
        url::Url::parse(&format!("{TG_API}/file/bot{token}/{path}"))?
    } else {
        let url = url::Url::parse(reference)?;
        anyhow::ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url
                    .host_str()
                    .is_some_and(|h| [".mycdn.me", ".max.ru", ".okcdn.ru"]
                        .iter()
                        .any(|suffix| h.ends_with(suffix))),
            "Unsupported media host"
        );
        url
    };
    let mut response = http.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            bytes.len() + chunk.len() <= media::MAX_INPUT,
            "Image too large"
        );
        bytes.extend(chunk);
    }
    Ok(media::import(s, None, &bytes, false).await?.url)
}

async fn ingest(s: &AppState) -> anyhow::Result<bool> {
    let row:Option<(Uuid,String,Vec<u8>,Vec<u8>,i32)>=sqlx::query_as("WITH claim AS (
        SELECT i.id,c.token_cipher FROM chat_bridge_inbox i JOIN chat_bridge_channels c ON c.provider=i.provider AND c.generation=i.generation AND c.enabled
        WHERE i.state IN ('working','queued') AND i.run_at<=now() ORDER BY i.id LIMIT 1 FOR UPDATE OF i SKIP LOCKED)
        UPDATE chat_bridge_inbox i SET state='working',attempts=attempts+1,run_at=now()+interval '10 minutes'
        FROM claim WHERE i.id=claim.id RETURNING i.id,i.provider,i.payload,claim.token_cipher,i.attempts").fetch_optional(&s.db).await?;
    let Some((id, p, payload, token, attempts)) = row else {
        return Ok(false);
    };
    let m: Message = serde_json::from_slice(&oauth_secret::open(&payload, &purpose(&p))?)?;
    let policy=super::guardian::policy(s).await?;
    if super::guardian::reject(&m.body)||super::guardian::reject(&m.author)||m.photo.is_some()&&!policy.images {
        sqlx::query("UPDATE chat_bridge_inbox SET state='skipped',payload=''::bytea WHERE id=$1 AND attempts=$2").bind(id).bind(attempts).execute(&s.db).await?;
        return Ok(true)
    }
    let held=if m.photo.is_some(){Some("Проверка вложения")}else{super::guardian::classify(&m.body,&policy)};
    let attachment = if let Some(reference) = m.photo {
        match picture(s, &p, &open_token(&p, &token)?, &reference).await {
            Ok(url) => Some(url),
            Err(_) => {
                sqlx::query("UPDATE chat_bridge_inbox SET state=CASE WHEN attempts>=4 THEN 'failed' ELSE 'queued' END,run_at=now()+interval '30 seconds'*attempts WHERE id=$1 AND attempts=$2 AND state='working'")
                    .bind(id).bind(attempts).execute(&s.db).await?;
                return Ok(true);
            }
        }
    } else {
        None
    };
    let mut tx = s.db.begin().await?;
    let inserted_id: Option<Uuid> = sqlx::query_scalar("INSERT INTO homepage_chat_messages(external_provider,external_group,external_message,external_author,body,attachment,is_deleted)
        SELECT i.provider,i.group_id,i.remote_id,$2,$3,$4,$6 FROM chat_bridge_inbox i JOIN chat_bridge_channels c ON c.provider=i.provider AND c.generation=i.generation AND c.enabled
        WHERE i.id=$1 AND i.attempts=$5 AND i.state='working'
         AND EXISTS(SELECT FROM site_settings WHERE key='community_chat_enabled' AND value='true')
         AND i.chat_generation=(SELECT generation FROM homepage_chat_generation FOR SHARE) ON CONFLICT DO NOTHING RETURNING id")
        .bind(id).bind(m.author).bind(&m.body).bind(&attachment).bind(attempts).bind(held.is_some()).fetch_optional(&mut *tx).await?;
    sqlx::query(
        "UPDATE chat_bridge_inbox SET state=$2,payload=''::bytea WHERE id=$1 AND attempts=$3",
    )
    .bind(id)
    .bind(if inserted_id.is_some() { "done" } else { "skipped" })
    .bind(attempts)
    .execute(&mut *tx)
    .await?;
    if let Some(mid)=inserted_id && held.is_some(){super::guardian::queue(&mut tx,mid,&m.body,held,attachment.is_some(),&policy).await?;}
    tx.commit().await?;
    if let Some(msg_id) = inserted_id && held.is_none() {
        s.chat_hub.publish_community_message(msg_id);
    }
    Ok(true)
}

async fn transmit(s: &AppState) -> anyhow::Result<()> {
    let job:Option<(Uuid,String,i64,Vec<u8>,String,String,Option<String>)>=sqlx::query_as("WITH claim AS (
        SELECT o.message_id,o.provider,c.group_id,c.token_cipher,m.nickname author,m.body,m.attachment
        FROM chat_bridge_outbox o JOIN chat_bridge_channels c ON c.provider=o.provider AND c.enabled AND c.generation=o.generation
        JOIN chat_public m ON m.id=o.message_id LEFT JOIN users u ON u.id=m.user_id
        WHERE o.state='queued' AND run_at<=now() AND NOT m.is_deleted AND m.archive_id IS NULL AND NOT coalesce(u.is_anonymized,false)
          AND EXISTS(SELECT FROM site_settings WHERE key='community_chat_enabled' AND value='true')
        ORDER BY o.message_id,o.provider LIMIT 1 FOR UPDATE OF o SKIP LOCKED)
        UPDATE chat_bridge_outbox o SET state='sending',attempt_at=now(),attempts=attempts+1
        FROM claim x WHERE o.message_id=x.message_id AND o.provider=x.provider
        RETURNING o.message_id,o.provider,x.group_id,x.token_cipher,x.author,x.body,x.attachment").fetch_optional(&s.db).await?;
    let Some((id, p, group, sealed, author, body, photo)) = job else {
        return Ok(());
    };
    let token = open_token(&p, &sealed)?;
    let http = client(s, &p).await?;
    let mut text = format!("{author}\n");
    text.extend(body.chars().take(3600));
    if let Some(path) = photo
        && media::image_location(&path).is_some()
    {
        text.push('\n');
        text.push_str(s.config.primary_origin.join(&path)?.as_str());
    }
    let req = if p == "telegram" {
        http.post(format!("{TG_API}/bot{token}/sendMessage"))
            .json(&json!({"chat_id":group,"text":text}))
    } else {
        http.post(format!("{MAX_API}/messages"))
            .query(&[("chat_id", group)])
            .header("Authorization", token)
            .json(&json!({"text":text}))
    };
    let outcome = match req.send().await {
        Ok(r) if r.status() == StatusCode::TOO_MANY_REQUESTS => "queued",
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v)
                if p == "telegram" && v["ok"] == true
                    || p == "max" && v.pointer("/message/body/mid").is_some() =>
            {
                "sent"
            }
            _ => "unconfirmed",
        },
        Ok(r) if r.status().is_client_error() => "failed",
        Err(e) if e.is_connect() => "queued",
        _ => "unconfirmed",
    };
    sqlx::query("UPDATE chat_bridge_outbox SET state=CASE WHEN $3='queued' AND attempts>=5 THEN 'failed' ELSE $3 END,
        run_at=now()+interval '1 minute'*attempts WHERE message_id=$1 AND provider=$2 AND state='sending'")
        .bind(id).bind(p).bind(outcome).execute(&s.db).await?;
    Ok(())
}

pub async fn worker(s: AppState) {
    loop {
        if let Ok(true) =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM chat_bridge_channels WHERE enabled)")
                .fetch_one(&s.db)
                .await
        {
            let _=sqlx::query("UPDATE chat_bridge_outbox SET state='unconfirmed' WHERE state='sending' AND attempt_at<now()-interval '10 minutes'").execute(&s.db).await;
            let (incoming, outgoing) = tokio::join!(ingest(&s), transmit(&s));
            if incoming.is_err() || outgoing.is_err() {
                tracing::warn!("Ошибка обработки очереди чата");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
}

#[derive(Deserialize)]
pub struct Retry {
    checked: Option<String>,
}

pub async fn retry(
    State(s): State<AppState>,
    Path((p, id)): Path<(String, Uuid)>,
    Extension(actor): Extension<AdminSession>,
    h: HeaderMap,
    Form(f): Form<Retry>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }
    let res=sqlx::query("UPDATE chat_bridge_outbox o SET state='queued',run_at=now(),attempts=0 FROM chat_bridge_channels c,homepage_chat_messages m
       WHERE o.provider=$1 AND o.message_id=$2 AND (o.state='failed' OR o.state='unconfirmed' AND $3) AND c.provider=o.provider
       AND c.enabled AND c.generation=o.generation AND m.id=o.message_id AND NOT m.is_deleted AND m.archive_id IS NULL")
       .bind(p).bind(id).bind(f.checked.is_some()).execute(&s.db).await?;
    if res.rows_affected() != 1 {
        return Err(bad("Проверьте статус доставки."));
    }
    Ok(Redirect::to("/admin/chat#messengers"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_private_messages_bots_and_protected_content() {
        let mut v = json!({"message":{"chat":{"type":"supergroup","id":-5},"from":{"first_name":"Анна","is_bot":false},"message_id":12,"text":"Привет"}});
        assert_eq!(incoming("telegram", &v).unwrap().0, -5);
        v["message"]["has_protected_content"] = json!(true);
        assert!(incoming("telegram", &v).is_none());
        v["message"]["has_protected_content"] = json!(false);
        v["message"]["from"]["is_bot"] = json!(true);
        assert!(incoming("telegram", &v).is_none());
        v["message"]["chat"]["type"] = json!("private");
        v["message"]["from"]["is_bot"] = json!(false);
        assert!(incoming("telegram", &v).is_none());
    }
    #[test]
    fn imports_only_max_group_messages() {
        let mut v = json!({"update_type":"message_created","message":{"recipient":{"chat_type":"chat","chat_id":42},"sender":{"name":"Анна","is_bot":false},"body":{"mid":"m.3","text":"Привет"}}});
        assert_eq!(incoming("max", &v).unwrap().1, "m.3");
        v["update_type"] = json!("message_edited");
        assert!(incoming("max", &v).is_none());
    }
}
