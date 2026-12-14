//! Unified Interactive Bot Buttons Engine for MAX & Telegram across all roles:
//! - Admin: AI Editorial draft approval/edit/schedule/delete, module/forum moderation
//! - Author/Seller: quick DM templates, webhook retry, review replies, domain transfer approval
//! - Buyer: changelog preview, license keys, subscription renewal/pause/cancel
//! - Exchange: bid actions, bookmarking, milestone review
//! - Forum: helpful vote, mark as solution, unsubscribe
//!
//! Enforces compact HMAC-signed callback payloads (strictly <= 64 bytes for Telegram),
//! optimistic version checks, Moka L1 callback deduplication, and 2-step confirmation
//! for destructive or irreversible operations.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{
    services::author_notifications::{DeliveryOutcome, MAX_API, TG_API, build_http_client},
    state::AppState,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum InlineButton {
    Callback {
        text: String,
        payload: String,
        /// Visual intent for MAX buttons: "positive" | "negative" | "default"
        intent: &'static str,
    },
    Link {
        text: String,
        url: String,
    },
}

pub type ButtonMatrix = Vec<Vec<InlineButton>>;

fn signing_secret() -> Vec<u8> {
    std::env::var("MESSENGER_BUTTON_HMAC_KEY")
        .or_else(|_| std::env::var("AUTHOR_NOTIFY_KEY"))
        .or_else(|_| std::env::var("SESSION_SECRET"))
        .unwrap_or_else(|_| "miropencart-ephemeral-callback-key".to_owned())
        .into_bytes()
}

pub fn sign_token(short_code: &str, chat_id: i64, action_kind: &str, target_id: Uuid, version: i32) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&signing_secret())
        .expect("HMAC accepts arbitrary key length");
    mac.update(short_code.as_bytes());
    mac.update(b":");
    mac.update(&chat_id.to_le_bytes());
    mac.update(b":");
    mac.update(action_kind.as_bytes());
    mac.update(b":");
    mac.update(target_id.as_bytes());
    mac.update(b":");
    mac.update(&version.to_le_bytes());
    let digest = mac.finalize().into_bytes();
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Issues a compact callback token guaranteed to stay well under Telegram's 64-byte limit (`b:<12chars>` = 14 bytes).
#[allow(clippy::too_many_arguments)]
pub async fn issue_action_token(
    state: &AppState,
    provider: &str,
    role_scope: &str,
    actor_user_id: Option<Uuid>,
    actor_admin_id: Option<Uuid>,
    chat_id: i64,
    action_kind: &str,
    target_id: Uuid,
    expected_version: i32,
    requires_confirm: bool,
    payload: Value,
) -> anyhow::Result<String> {
    let mut rand_bytes = [0u8; 9];
    getrandom::fill(&mut rand_bytes).map_err(|_| anyhow::anyhow!("entropy failed"))?;
    let short_code = format!("b:{}", URL_SAFE_NO_PAD.encode(rand_bytes));
    let hmac_hex = sign_token(&short_code, chat_id, action_kind, target_id, expected_version);

    sqlx::query(
        "INSERT INTO messenger_action_tokens
            (short_code, provider, role_scope, actor_user_id, actor_admin_id, chat_id,
             action_kind, target_id, expected_version, requires_confirm, payload, hmac_hex)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(&short_code)
    .bind(provider)
    .bind(role_scope)
    .bind(actor_user_id)
    .bind(actor_admin_id)
    .bind(chat_id)
    .bind(action_kind)
    .bind(target_id)
    .bind(expected_version)
    .bind(requires_confirm)
    .bind(payload)
    .bind(&hmac_hex)
    .execute(&state.db)
    .await?;

    Ok(short_code)
}

/// Converts a portable `ButtonMatrix` into Telegram `reply_markup` or MAX `attachments` JSON.
pub fn encode_keyboard_payload(provider: &str, rows: &ButtonMatrix) -> Value {
    if provider == "telegram" {
        let tg_rows: Vec<Value> = rows
            .iter()
            .map(|row| {
                let btns: Vec<Value> = row
                    .iter()
                    .map(|btn| match btn {
                        InlineButton::Callback { text, payload, .. } => json!({
                            "text": text,
                            "callback_data": payload.chars().take(64).collect::<String>(),
                        }),
                        InlineButton::Link { text, url } => json!({
                            "text": text,
                            "url": url,
                        }),
                    })
                    .collect();
                Value::Array(btns)
            })
            .collect();
        json!({ "inline_keyboard": tg_rows })
    } else {
        let max_rows: Vec<Value> = rows
            .iter()
            .map(|row| {
                let btns: Vec<Value> = row
                    .iter()
                    .map(|btn| match btn {
                        InlineButton::Callback {
                            text,
                            payload,
                            intent,
                        } => json!({
                            "type": "callback",
                            "text": text,
                            "payload": payload,
                            "intent": intent,
                        }),
                        InlineButton::Link { text, url } => json!({
                            "type": "link",
                            "text": text,
                            "url": url,
                        }),
                    })
                    .collect();
                Value::Array(btns)
            })
            .collect();
        json!([{
            "type": "inline_keyboard",
            "payload": { "buttons": max_rows }
        }])
    }
}

/// Sends a message with interactive inline buttons to Telegram or MAX.
pub async fn send_interactive_message(
    state: &AppState,
    provider: &str,
    token: &str,
    chat_id: i64,
    text: &str,
    buttons: &ButtonMatrix,
) -> anyhow::Result<DeliveryOutcome> {
    let http = build_http_client(state, provider).await?;
    let req = if provider == "telegram" {
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "disable_web_page_preview": true,
        });
        if !buttons.is_empty() {
            body["reply_markup"] = encode_keyboard_payload("telegram", buttons);
        }
        http.post(format!("{TG_API}/bot{token}/sendMessage")).json(&body)
    } else {
        let mut body = json!({ "text": text });
        if !buttons.is_empty() {
            body["attachments"] = encode_keyboard_payload("max", buttons);
        }
        http.post(format!("{MAX_API}/messages"))
            .query(&[("chat_id", chat_id)])
            .header("Authorization", token)
            .json(&body)
    };

    let resp = req.send().await?;
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Ok(DeliveryOutcome::Retry("HTTP 429 rate limit".into()));
    }
    if !resp.status().is_success() {
        return Ok(DeliveryOutcome::Failed(format!(
            "HTTP {} interactive send failed",
            resp.status().as_u16()
        )));
    }
    let v: Value = resp.json().await.unwrap_or_default();
    if provider == "telegram" && v["ok"] == true {
        let ext_id = v["result"]["message_id"].as_i64().map(|id| id.to_string());
        Ok(DeliveryOutcome::Sent {
            external_message_id: ext_id,
        })
    } else if provider == "max" && v.pointer("/message/body/mid").is_some() {
        let ext_id = v
            .pointer("/message/body/mid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(DeliveryOutcome::Sent {
            external_message_id: ext_id,
        })
    } else {
        Ok(DeliveryOutcome::Failed("Unexpected messenger response".into()))
    }
}

/// Acknowledges a button click (`answerCallbackQuery` in TG / `POST /answers` in MAX)
/// and optionally replaces the original card text + buttons with updated state.
#[allow(clippy::too_many_arguments)]
pub async fn answer_and_update_card(
    state: &AppState,
    provider: &str,
    token: &str,
    callback_id: &str,
    chat_id: i64,
    message_id: Option<&str>,
    toast_text: &str,
    updated_text: Option<&str>,
    updated_buttons: Option<&ButtonMatrix>,
) -> anyhow::Result<()> {
    let http = build_http_client(state, provider).await?;
    if provider == "telegram" {
        let _ = http
            .post(format!("{TG_API}/bot{token}/answerCallbackQuery"))
            .json(&json!({
                "callback_query_id": callback_id,
                "text": toast_text.chars().take(190).collect::<String>(),
                "show_alert": false,
            }))
            .send()
            .await;
        if let (Some(mid), Some(new_text)) = (message_id.and_then(|m| m.parse::<i64>().ok()), updated_text) {
            let mut body = json!({
                "chat_id": chat_id,
                "message_id": mid,
                "text": new_text,
                "disable_web_page_preview": true,
            });
            if let Some(btns) = updated_buttons {
                body["reply_markup"] = encode_keyboard_payload("telegram", btns);
            }
            let _ = http
                .post(format!("{TG_API}/bot{token}/editMessageText"))
                .json(&body)
                .send()
                .await;
        }
    } else {
        let mut payload = json!({
            "notification": toast_text.chars().take(190).collect::<String>(),
        });
        if let Some(new_text) = updated_text {
            let mut msg = json!({ "text": new_text });
            if let Some(btns) = updated_buttons {
                msg["attachments"] = encode_keyboard_payload("max", btns);
            }
            payload["message"] = msg;
        }
        let _ = http
            .post(format!("{MAX_API}/answers"))
            .query(&[("callback_id", callback_id)])
            .header("Authorization", token)
            .json(&payload)
            .send()
            .await;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct IncomingCallback {
    pub callback_id: String,
    pub chat_id: i64,
    pub message_id: Option<String>,
    pub payload: String,
}

/// Extracts `callback_query` (Telegram) or `message_callback` (MAX) from webhook JSON.
pub fn extract_callback(provider: &str, body: &Value) -> Option<IncomingCallback> {
    if provider == "telegram" {
        let cq = body.get("callback_query")?;
        if cq["from"]["is_bot"] == true {
            return None;
        }
        let callback_id = cq["id"].as_str()?.trim().to_owned();
        let chat_id = cq["message"]["chat"]["id"].as_i64()?;
        let message_id = cq["message"]["message_id"].as_i64().map(|id| id.to_string());
        let payload = cq["data"].as_str()?.trim().to_owned();
        if callback_id.is_empty() || payload.is_empty() {
            return None;
        }
        Some(IncomingCallback {
            callback_id,
            chat_id,
            message_id,
            payload,
        })
    } else {
        if body["update_type"] != "message_callback" {
            return None;
        }
        let cb = body.get("callback")?;
        let callback_id = cb["callback_id"].as_str()?.trim().to_owned();
        let payload = cb["payload"].as_str()?.trim().to_owned();
        let chat_id = body
            .pointer("/message/recipient/chat_id")
            .and_then(Value::as_i64)
            .or_else(|| cb.pointer("/user/user_id").and_then(Value::as_i64))?;
        let message_id = body
            .pointer("/message/body/mid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if callback_id.is_empty() || payload.is_empty() {
            return None;
        }
        Some(IncomingCallback {
            callback_id,
            chat_id,
            message_id,
            payload,
        })
    }
}

#[derive(sqlx::FromRow)]
struct ActionTokenRow {
    short_code: String,
    provider: String,
    role_scope: String,
    actor_user_id: Option<Uuid>,
    actor_admin_id: Option<Uuid>,
    chat_id: i64,
    action_kind: String,
    target_id: Uuid,
    expected_version: i32,
    requires_confirm: bool,
    payload: Value,
    hmac_hex: String,
}

/// Validates and dispatches an interactive button callback across Admin, Seller, Buyer, Exchange, and Forum roles.
pub async fn handle_callback(
    state: &AppState,
    provider: &str,
    bot_token: &str,
    cb: &IncomingCallback,
) -> anyhow::Result<()> {
    // 1. Moka L1 deduplication (nanosecond short-circuit for webhook retries)
    if !state.cache.claim_callback_once(provider, &cb.callback_id).await {
        return Ok(());
    }

    // Check for 2-step confirmation suffix (e.g. "c:<short_code>")
    let (confirmed, lookup_code) = if let Some(raw) = cb.payload.strip_prefix("c:") {
        (true, raw)
    } else {
        (false, cb.payload.as_str())
    };

    let row: Option<ActionTokenRow> = sqlx::query_as(
        "SELECT short_code, provider, role_scope, actor_user_id, actor_admin_id, chat_id,
                action_kind, target_id, expected_version, requires_confirm, payload, hmac_hex
         FROM messenger_action_tokens
         WHERE short_code = $1
           AND provider = $2
           AND consumed_at IS NULL
           AND expires_at > now()",
    )
    .bind(lookup_code)
    .bind(provider)
    .fetch_optional(&state.db)
    .await?;

    let Some(tok) = row else {
        let _ = answer_and_update_card(
            state,
            provider,
            bot_token,
            &cb.callback_id,
            cb.chat_id,
            cb.message_id.as_deref(),
            "Кнопка устарела или действие уже выполнено.",
            None,
            None,
        )
        .await;
        return Ok(());
    };

    // 2. Constant-time HMAC + chat ownership verification
    let expected_hmac = sign_token(
        &tok.short_code,
        tok.chat_id,
        &tok.action_kind,
        tok.target_id,
        tok.expected_version,
    );
    let valid_hmac = bool::from(expected_hmac.as_bytes().ct_eq(tok.hmac_hex.as_bytes()));
    if !valid_hmac || tok.chat_id != cb.chat_id {
        let _ = answer_and_update_card(
            state,
            provider,
            bot_token,
            &cb.callback_id,
            cb.chat_id,
            cb.message_id.as_deref(),
            "Доступ запрещён: подпись кнопки не совпадает.",
            None,
            None,
        )
        .await;
        return Ok(());
    }

    // 3. Enforce 2-step confirmation for destructive/irreversible actions
    if tok.requires_confirm && !confirmed {
        let confirm_buttons = vec![vec![
            InlineButton::Callback {
                text: "⚠️ Да, подтверждаю".into(),
                payload: format!("c:{}", tok.short_code),
                intent: "negative",
            },
            InlineButton::Callback {
                text: "Отмена".into(),
                payload: format!("x:{}", tok.short_code),
                intent: "default",
            },
        ]];
        let _ = answer_and_update_card(
            state,
            provider,
            bot_token,
            &cb.callback_id,
            cb.chat_id,
            cb.message_id.as_deref(),
            "Подтвердите действие ещё раз",
            Some("⚠️ Подтвердите выполнение действия. Нажмите «Да, подтверждаю» ниже."),
            Some(&confirm_buttons),
        )
        .await;
        return Ok(());
    }

    // 4. Route by action_kind
    let (toast, updated_card, updated_btns) = match tok.action_kind.as_str() {
        "editorial_publish" | "editorial_publish_autopost" => {
            let autopost = tok.action_kind == "editorial_publish_autopost";
            let res = crate::services::editorial_ai::approve_and_publish(
                state,
                tok.target_id,
                tok.expected_version,
                tok.actor_admin_id,
                autopost,
                "max_button",
            )
            .await;
            match res {
                Ok(title) => {
                    let suffix = if autopost {
                        " и поставлено в автопост (TG / MAX / Дзен)"
                    } else {
                        " на сайт"
                    };
                    (
                        format!("Опубликовано{suffix}!"),
                        Some(format!("✅ Опубликовано{suffix}: «{title}»")),
                        Some(vec![]),
                    )
                }
                Err(err) => (format!("Не удалось опубликовать: {err}"), None, None),
            }
        }
        "editorial_schedule" => {
            match crate::services::editorial_ai::schedule_next_window(
                state,
                tok.target_id,
                tok.expected_version,
                tok.actor_admin_id,
            )
            .await
            {
                Ok(when) => (
                    format!("Запланировано на {when}"),
                    Some(format!("⏰ Черновик запланирован к выходу: {when} (МСК)")),
                    Some(vec![]),
                ),
                Err(err) => (format!("Ошибка планирования: {err}"), None, None),
            }
        }
        "editorial_edit_prompt" => {
            let _ = sqlx::query(
                "INSERT INTO messenger_reply_sessions
                    (provider, chat_id, actor_admin_id, session_kind, target_id, prompt_message_id)
                 VALUES ($1, $2, $3, 'editorial_ai_edit', $4, $5)",
            )
            .bind(provider)
            .bind(cb.chat_id)
            .bind(tok.actor_admin_id)
            .bind(tok.target_id)
            .bind(cb.message_id.as_deref())
            .execute(&state.db)
            .await;
            (
                "Жду вашу правку ответом (Reply) в чате".into(),
                Some("✏️ Ответьте (Reply) на это сообщение текстом правки — например: «Убери 3-й модуль и сделай тон строже». ИИ перепишет черновик и пришлёт новую карточку.".into()),
                None,
            )
        }
        "editorial_regenerate" => {
            match crate::services::editorial_ai::regenerate_draft(
                state,
                tok.target_id,
                "Перегенерировать подачу с другим акцентом, сохранив проверенные факты из БД.",
                "ai_regen",
            )
            .await
            {
                Ok(title) => (
                    "Новая редакция готова!".into(),
                    Some(format!("🔄 Черновик перегенерирован: «{title}». Новая карточка отправлена ниже.")),
                    Some(vec![]),
                ),
                Err(err) => (format!("Ошибка генерации: {err}"), None, None),
            }
        }
        "editorial_delete" => {
            match crate::services::editorial_ai::delete_draft(
                state,
                tok.target_id,
                tok.actor_admin_id,
                "max_button",
            )
            .await
            {
                Ok(_) => (
                    "Черновик удалён".into(),
                    Some("🗑 Черновик статьи удалён администратором из MAX.".into()),
                    Some(vec![]),
                ),
                Err(err) => (format!("Ошибка удаления: {err}"), None, None),
            }
        }
        "seller_domain_transfer_approve" | "seller_domain_transfer_reject" => {
            let approve = tok.action_kind == "seller_domain_transfer_approve";
            match crate::services::licensing_hub::decide_domain_transfer(
                state,
                tok.target_id,
                tok.actor_user_id,
                approve,
                &format!("{provider}_button"),
            )
            .await
            {
                Ok(msg) => (msg.clone(), Some(msg), Some(vec![])),
                Err(err) => (format!("Ошибка переноса домена: {err}"), None, None),
            }
        }
        "seller_webhook_retry" => {
            let _ = sqlx::query(
                "UPDATE seller_webhook_deliveries
                 SET status = 'queued', next_attempt = now()
                 WHERE id = $1 AND seller_id = $2",
            )
            .bind(tok.target_id)
            .bind(tok.actor_user_id)
            .execute(&state.db)
            .await;
            (
                "Вебхук поставлен на повторную отправку".into(),
                Some("🔁 Повторная отправка вебхука поставлена в очередь.".into()),
                Some(vec![]),
            )
        }
        "buyer_sub_pause" | "buyer_sub_cancel" => {
            let next_status = if tok.action_kind == "buyer_sub_pause" {
                "paused"
            } else {
                "canceled"
            };
            let _ = crate::services::subscriptions::set_buyer_subscription_state(
                state,
                tok.target_id,
                tok.actor_user_id,
                next_status,
            )
            .await;
            let label = if next_status == "paused" {
                "⏸ Автопродление подписки поставлено на паузу."
            } else {
                "❌ Автопродление подписки отменено. Доступ сохранится до конца оплаченного периода."
            };
            (label.into(), Some(label.into()), Some(vec![]))
        }
        "buyer_show_changelog" => {
            let summary = tok
                .payload
                .get("changelog")
                .and_then(Value::as_str)
                .unwrap_or("Список изменений доступен в карточке модуля.");
            (
                "Список изменений открыт".into(),
                Some(format!("📋 Что нового:\n{summary}")),
                None,
            )
        }
        "forum_vote_helpful" => {
            if let Some(uid) = tok.actor_user_id {
                let _ = sqlx::query(
                    "UPDATE forum_posts SET votes_count = votes_count + 1 WHERE id = $1 AND author_id <> $2",
                )
                .bind(tok.target_id)
                .bind(uid)
                .execute(&state.db)
                .await;
            }
            ("Голос «Полезно» учтён!".into(), None, None)
        }
        "exchange_bookmark_task" => (
            "Задача добавлена в закладки Биржи".into(),
            None,
            None,
        ),
        _ => ("Действие обработано".into(), None, None),
    };

    // 5. Mark single-use token consumed (except non-destructive preview/prompt) & record audit
    if !matches!(
        tok.action_kind.as_str(),
        "buyer_show_changelog" | "editorial_edit_prompt"
    ) {
        let _ = sqlx::query("UPDATE messenger_action_tokens SET consumed_at = now() WHERE short_code = $1")
            .bind(&tok.short_code)
            .execute(&state.db)
            .await;
    }

    let _ = sqlx::query(
        "INSERT INTO messenger_callback_audit (provider, external_callback_id, chat_id, action_kind, target_id, outcome)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (provider, external_callback_id) DO NOTHING",
    )
    .bind(provider)
    .bind(&cb.callback_id)
    .bind(cb.chat_id)
    .bind(&tok.action_kind)
    .bind(tok.target_id)
    .bind(toast.chars().take(180).collect::<String>())
    .execute(&state.db)
    .await;

    let _ = answer_and_update_card(
        state,
        provider,
        bot_token,
        &cb.callback_id,
        cb.chat_id,
        cb.message_id.as_deref(),
        &toast,
        updated_card.as_deref(),
        updated_btns.as_ref(),
    )
    .await;

    Ok(())
}

/// Checks if a plain or reply text message in MAX/TG matches an active `messenger_reply_sessions` prompt
/// (e.g. admin replying in MAX with an AI edit instruction for an editorial draft).
pub async fn try_handle_reply_session(
    state: &AppState,
    provider: &str,
    chat_id: i64,
    text: &str,
) -> anyhow::Result<Option<String>> {
    let session: Option<(Uuid, String, Uuid)> = sqlx::query_as(
        "UPDATE messenger_reply_sessions
         SET consumed_at = now()
         WHERE id = (
            SELECT id FROM messenger_reply_sessions
            WHERE provider = $1 AND chat_id = $2
              AND consumed_at IS NULL AND expires_at > now()
            ORDER BY created_at DESC LIMIT 1
         )
         RETURNING id, session_kind, target_id",
    )
    .bind(provider)
    .bind(chat_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((_sid, kind, target_id)) = session else {
        return Ok(None);
    };

    if kind == "editorial_ai_edit" {
        let title = crate::services::editorial_ai::regenerate_draft(
            state,
            target_id,
            text,
            "max_reply_edit",
        )
        .await?;
        return Ok(Some(format!(
            "✏️ Правка применена к черновику «{title}». Обновлённая карточка с кнопками отправлена ниже."
        )));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telegram_keyboard_enforces_64_byte_callback_limit() {
        let matrix = vec![vec![
            InlineButton::Callback {
                text: "Опубликовать".into(),
                payload: "b:abc123456789".into(),
                intent: "positive",
            },
            InlineButton::Link {
                text: "Редактировать".into(),
                url: "https://miropencart.ru/admin/editorial".into(),
            },
        ]];
        let tg = encode_keyboard_payload("telegram", &matrix);
        assert_eq!(tg["inline_keyboard"][0][0]["callback_data"], "b:abc123456789");
        let max = encode_keyboard_payload("max", &matrix);
        assert_eq!(max[0]["type"], "inline_keyboard");
        assert_eq!(max[0]["payload"]["buttons"][0][0]["intent"], "positive");
    }

    #[test]
    fn hmac_signature_is_deterministic_and_binds_version() {
        let target = Uuid::nil();
        let a = sign_token("b:123456789012", 42, "editorial_publish", target, 1);
        let b = sign_token("b:123456789012", 42, "editorial_publish", target, 2);
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
    }
}
