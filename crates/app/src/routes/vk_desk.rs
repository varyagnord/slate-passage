use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::autopublish,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use serde_json::Value;
use uuid::Uuid;
fn configured_group_id() -> Option<i64> {
    std::env::var("VK_COMMUNITY_GROUP_ID")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|&id| id > 0)
}
fn unavailable() -> AppError {
    AppError::BadRequest("ВК не подтвердил операцию. Перед повтором обновите диалог.".into())
}
async fn call(
    state: &AppState,
    method: &str,
    mut params: Vec<(&str, String)>,
) -> Result<Value, AppError> {
    let (group_id, data): (i64, Vec<u8>) = if let Some(gid) = configured_group_id() {
        sqlx::query_as("SELECT group_id, ciphertext FROM vk_community WHERE group_id=$1")
            .bind(gid)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(unavailable)?
    } else {
        sqlx::query_as(
            "SELECT group_id, ciphertext FROM vk_community ORDER BY updated_at DESC LIMIT 1",
        )
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(unavailable)?
    };
    let token = autopublish::open_token("vk-community", &data).map_err(|_| unavailable())?;
    params.extend([
        ("access_token", token),
        ("v", "5.199".into()),
        ("group_id", group_id.to_string()),
    ]);
    let res = state
        .oauth_http
        .post(format!("https://api.vk.ru/method/{method}"))
        .form(&params)
        .send()
        .await
        .map_err(|_| unavailable())?;
    if !res.status().is_success() {
        return Err(unavailable());
    }
    let mut value = res.json::<Value>().await.map_err(|_| unavailable())?;
    if value["response"].is_null() {
        return Err(unavailable());
    }
    Ok(value["response"].take())
}
#[derive(serde::Deserialize)]
pub struct Filter {
    peer: Option<i64>,
    offset: Option<u32>,
}
pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Query(q): Query<Filter>,
) -> Result<impl IntoResponse, AppError> {
    if admin.user_id != admin_access::OWNER || !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let offset = q.offset.unwrap_or_default().min(100000);
    let peer = q.peer.unwrap_or_default();
    let mut rows = Vec::new();
    let mut can_write = false;
    let mut next = 0;
    let connected = if let Some(gid) = configured_group_id() {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM vk_community WHERE group_id=$1)",
        )
        .bind(gid)
        .fetch_one(&state.db)
        .await?
    } else {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM vk_community)")
            .fetch_one(&state.db)
            .await?
    };
    if connected {
        let mut params = vec![("offset", offset.to_string()), ("count", "30".to_owned())];
        let method = if peer == 0 {
            "messages.getConversations"
        } else {
            params.push(("peer_id", peer.to_string()));
            "messages.getHistory"
        };
        let response = call(&state, method, params).await?;
        let items = response["items"].as_array().ok_or_else(unavailable)?;
        if response["count"].as_u64().unwrap_or_default() > u64::from(offset) + 30
            && offset < 100000
        {
            next = offset + 30;
        }
        for item in items {
            let (id, msg, info) = if peer == 0 {
                let c = &item["conversation"];
                let Some(id) = c["peer"]["id"].as_i64() else {
                    continue;
                };
                (
                    id,
                    &item["last_message"],
                    format!(
                        "Непрочитанных · {}",
                        c["unread_count"].as_u64().unwrap_or_default()
                    ),
                )
            } else {
                can_write = true;
                (
                    peer,
                    item,
                    if item["out"] == 1 {
                        "Вы".into()
                    } else {
                        "Собеседник".into()
                    },
                )
            };
            let mut text = msg["text"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(if peer == 0 { 150 } else { 4096 })
                .collect::<String>();
            if msg["attachments"].as_array().is_some_and(|v| !v.is_empty()) {
                text.push_str(" · Вложения в ВК");
            }
            rows.push((id, text, info));
        }
        if peer != 0 {
            rows.reverse();
        }
    }
    Ok(super::visitor::no_store(HtmlTemplate(
        miropencart_templates::VkDesk {
            lang,
            rows,
            connected,
            peer,
            can_write,
            next,
            offset,
            previous: offset.saturating_sub(30),
            nonce: Uuid::new_v4().as_u128().rem_euclid(2147483646) as i32 + 1,
        },
    )))
}
#[derive(serde::Deserialize)]
pub struct Answer {
    peer: i64,
    nonce: i32,
    body: String,
}
pub async fn reply(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Answer>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if admin.user_id != admin_access::OWNER || !admin.fresh {
        return Err(AppError::Forbidden);
    }
    if f.nonce <= 0 || f.peer == 0 || f.body.trim().is_empty() || f.body.chars().count() > 4000 {
        return Err(AppError::BadRequest("Проверьте текст ответа.".into()));
    }
    let recent = call(
        &state,
        "messages.getHistory",
        vec![("peer_id", f.peer.to_string()), ("count", "1".into())],
    )
    .await?;
    if recent["items"][0]["peer_id"] != f.peer {
        return Err(AppError::Forbidden);
    }
    let answer = call(
        &state,
        "messages.send",
        vec![
            ("peer_id", f.peer.to_string()),
            ("random_id", f.nonce.to_string()),
            ("message", f.body.trim().into()),
        ],
    )
    .await?;
    if !answer.as_u64().is_some_and(|id| id > 0) {
        return Err(unavailable());
    }
    Ok(Redirect::to(&format!(
        "/admin/autopublish/vk?peer={}",
        f.peer
    )))
}
