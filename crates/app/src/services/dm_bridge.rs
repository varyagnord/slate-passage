use crate::{
    error::AppError,
    services::{
        auth::issue_token,
        cache::UserUnreadCounters,
        chat_hub::UserLiveEvent,
        mail,
        signature_crypto::sha256,
    },
    state::AppState,
};
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginChannel {
    Web,
    Telegram,
    Max,
    Email,
}

impl OriginChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Telegram => "telegram",
            Self::Max => "max",
            Self::Email => "email",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantRole {
    Buyer,
    Seller,
}

impl ParticipantRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Buyer => "buyer",
            Self::Seller => "seller",
        }
    }
}

pub fn sanitize_dm_text(raw: &str, max_chars: usize) -> String {
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Strips email quote headers (`On ... wrote:`, `... написал(а):`), `>` quote blocks,
/// standard `-- ` signatures, and mobile boilerplate from incoming email replies.
pub fn extract_email_reply_body(plain: &str, stripped_text: Option<&str>) -> Option<String> {
    let source = stripped_text
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(plain);
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");

    let mut kept: Vec<&str> = Vec::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();

        // Standard RFC 3676 signature separator
        if trimmed == "--" || trimmed == "-- " || trimmed == "___" || trimmed == "---" {
            break;
        }
        // Quoted line
        if trimmed.starts_with('>') {
            break;
        }
        // Outlook / Yandex / Mail.ru / Gmail reply dividers (RU + EN)
        if trimmed.starts_with("-----Original Message-----")
            || trimmed.starts_with("---- Исходное сообщение ----")
            || trimmed.starts_with("-------- Пересылаемое сообщение --------")
            || trimmed.starts_with("От кого:")
            || lower.starts_with("from:")
            || trimmed.starts_with("Отправлено:")
            || lower.starts_with("sent from my ")
            || trimmed.starts_with("Отправлено с моего ")
            || trimmed.starts_with("Отправлено с iPhone")
            || trimmed.starts_with("Отправлено из Почты")
        {
            break;
        }
        // `On Sun, Dec 13, 2026 ... wrote:` or `13.12.2026, 15:40, ... написал(а):`
        if (lower.starts_with("on ") && lower.ends_with("wrote:"))
            || lower.ends_with("написал:")
            || lower.ends_with("написала:")
            || lower.ends_with("написал(а):")
        {
            break;
        }

        kept.push(line.trim_end());
    }

    let joined = kept.join("\n").trim().to_owned();
    let clean = sanitize_dm_text(&joined, 2_000);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Converts simple HTML email payload to plain text when `text/plain` is missing.
pub fn html_to_plain_fallback(html: &str) -> String {
    let pre = html
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("</p>", "\n")
        .replace("</div>", "\n");
    let mut out = String::with_capacity(pre.len());
    let mut in_tag = false;
    for ch in pre.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

/// Extracts the `+token` subaddress from an inbound recipient address such as:
/// `"Мир OpenCart <reply+tok_abc@miropencart.ru>"` or `dm+tok_abc@reply.miropencart.ru`.
pub fn extract_reply_token_from_address(address: &str) -> Option<String> {
    // Handle comma-separated To/Delivered-To header lists
    for part in address.split(',') {
        let candidate = part
            .rsplit_once('<')
            .and_then(|(_, right)| right.split_once('>'))
            .map(|(inner, _)| inner)
            .unwrap_or(part)
            .trim();
        let Some((local, _domain)) = candidate.split_once('@') else {
            continue;
        };
        let Some((_, raw_token)) = local.split_once('+') else {
            continue;
        };
        let tok = raw_token.trim();
        if (16..=128).contains(&tok.len())
            && tok
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Some(tok.to_owned());
        }
    }
    None
}

/// Normalizes an email header (`"Иван <User@Example.RU>"` -> `"user@example.ru"`).
pub fn normalize_sender_email(raw: &str) -> Option<String> {
    let inner = raw
        .rsplit_once('<')
        .and_then(|(_, right)| right.split_once('>'))
        .map(|(addr, _)| addr)
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    mail::email_address(&inner)
}

/// Formats `Reply-To` email address with `+token` subaddress based on Admin/env config.
pub fn build_reply_to_address(base_reply_address: &str, token: &str) -> Option<String> {
    let trimmed = base_reply_address.trim();
    let base = if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if let Ok(env_addr) = std::env::var("DM_REPLY_ADDRESS")
        && !env_addr.trim().is_empty()
    {
        env_addr.trim().to_owned()
    } else {
        return None;
    };
    let (local, domain) = base.split_once('@')?;
    let clean_local = local.split('+').next().unwrap_or(local).trim();
    if clean_local.is_empty() || domain.trim().is_empty() {
        return None;
    }
    Some(format!("{clean_local}+{token}@{}", domain.trim()))
}

/// Records mapping between an outbound Telegram/MAX notification and its DM thread
/// so the author's reply in Telegram or MAX routes straight back to the buyer.
pub async fn record_messenger_dm_binding(
    db: &PgPool,
    provider: &str,
    chat_id: i64,
    external_message_id: &str,
    dm_message_id: Uuid,
) -> anyhow::Result<()> {
    if external_message_id.trim().is_empty() {
        return Ok(());
    }
    let row: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT dm.conversation_id, c.seller_id
         FROM direct_messages dm
         JOIN conversations c ON c.id = dm.conversation_id
         WHERE dm.id = $1",
    )
    .bind(dm_message_id)
    .fetch_optional(db)
    .await?;

    let Some((conversation_id, seller_id)) = row else {
        return Ok(());
    };

    sqlx::query(
        "INSERT INTO author_notify_dm_bindings
            (provider, external_chat_id, external_message_id, conversation_id, seller_id, direct_message_id)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (provider, external_chat_id, external_message_id) DO NOTHING",
    )
    .bind(provider)
    .bind(chat_id)
    .bind(external_message_id.trim())
    .bind(conversation_id)
    .bind(seller_id)
    .bind(dm_message_id)
    .execute(db)
    .await?;

    Ok(())
}

/// Queue email notification for the counterparty of a new DM message (respecting admin switches & user preferences).
pub async fn enqueue_dm_email(
    db: &PgPool,
    conversation_id: Uuid,
    direct_message_id: Uuid,
    recipient_id: Uuid,
    recipient_role: ParticipantRole,
    module_title: &str,
    sender_name: &str,
    body: &str,
    lang: &str,
) -> anyhow::Result<()> {
    let excerpt = sanitize_dm_text(body, 600);
    if excerpt.is_empty() {
        return Ok(());
    }

    let clean_title = sanitize_dm_text(module_title, 140);
    let clean_sender = sanitize_dm_text(sender_name, 80);

    let role_gate = match recipient_role {
        ParticipantRole::Seller => {
            "AND coalesce((SELECT notify_dm_email FROM author_notification_prefs WHERE seller_id = u.id), true)"
        }
        ParticipantRole::Buyer => "AND u.dm_email_notifications",
    };

    let sql = format!(
        "INSERT INTO dm_email_outbox
            (conversation_id, direct_message_id, recipient_id, recipient_role, module_title, sender_name, message_excerpt, lang)
         SELECT
            $1, $2, u.id, $3, $4, $5, $6, $7
         FROM users u
         CROSS JOIN dm_email_bridge_settings s
         WHERE u.id = $8
           AND s.notify_enabled = true
           AND u.email_verified_at IS NOT NULL
           AND NOT u.is_anonymized
           AND u.email IS NOT NULL
           {role_gate}
         ON CONFLICT (recipient_id, direct_message_id) DO NOTHING"
    );

    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(conversation_id)
        .bind(direct_message_id)
        .bind(recipient_role.as_str())
        .bind(clean_title)
        .bind(clean_sender)
        .bind(excerpt)
        .bind(lang)
        .bind(recipient_id)
        .execute(db)
        .await?;

    Ok(())
}

/// Dispatches all counterparty notifications (Telegram/MAX for seller, Email for seller or buyer)
/// while suppressing bounce-backs to the originating channel.
pub async fn dispatch_dm_counterparty_notifications(
    db: &PgPool,
    conversation_id: Uuid,
    direct_message_id: Uuid,
    sender_id: Uuid,
    origin: OriginChannel,
    body: &str,
) -> anyhow::Result<()> {
    let meta: Option<(Uuid, Uuid, String, String, String)> = sqlx::query_as(
        "SELECT c.buyer_id, c.seller_id, m.title,
                coalesce(u.display_name, 'Участник'),
                coalesce(u.preferred_lang, 'ru')
         FROM conversations c
         JOIN modules m ON m.id = c.module_id
         LEFT JOIN users u ON u.id = $2
         WHERE c.id = $1 AND NOT EXISTS (
           SELECT 1 FROM dm_mutes d WHERE d.conversation_id=c.id
             AND d.user_id=CASE WHEN c.buyer_id=$2 THEN c.seller_id ELSE c.buyer_id END
         )",
    )
    .bind(conversation_id)
    .bind(sender_id)
    .fetch_optional(db)
    .await?;

    let Some((buyer_id, seller_id, module_title, sender_name, _sender_lang)) = meta else {
        return Ok(());
    };

    let preview: String = sanitize_dm_text(body, 280);
    if preview.is_empty() {
        return Ok(());
    }

    if sender_id == buyer_id {
        // Buyer -> Author: notify Author via Telegram/MAX + Email (unless somehow originated from Email? Actually if buyer replied via Email, author STILL wants Email/TG/MAX!).
        let _ = crate::services::author_notifications::enqueue_event(
            db,
            seller_id,
            crate::services::author_notifications::AuthorEventKind::Dm,
            Some(&format!("dm:{direct_message_id}")),
            &format!("Новое сообщение от покупателя ({sender_name}) · «{module_title}»"),
            &preview,
            &format!("/seller/messages/{conversation_id}"),
        )
        .await;

        let seller_lang: String = sqlx::query_scalar(
            "SELECT coalesce(preferred_lang, 'ru') FROM users WHERE id = $1",
        )
        .bind(seller_id)
        .fetch_optional(db)
        .await?
        .unwrap_or_else(|| "ru".to_owned());

        let _ = enqueue_dm_email(
            db,
            conversation_id,
            direct_message_id,
            seller_id,
            ParticipantRole::Seller,
            &module_title,
            &sender_name,
            body,
            &seller_lang,
        )
        .await;
    } else if sender_id == seller_id {
        // Author -> Buyer: notify Buyer via Email
        let buyer_lang: String = sqlx::query_scalar(
            "SELECT coalesce(preferred_lang, 'ru') FROM users WHERE id = $1",
        )
        .bind(buyer_id)
        .fetch_optional(db)
        .await?
        .unwrap_or_else(|| "ru".to_owned());

        let _ = enqueue_dm_email(
            db,
            conversation_id,
            direct_message_id,
            buyer_id,
            ParticipantRole::Buyer,
            &module_title,
            &sender_name,
            body,
            &buyer_lang,
        )
        .await;
    } else if origin == OriginChannel::Web {
        // Staff message in DM -> notify Buyer and Seller by Email (and Seller in TG/MAX)
        let _ = enqueue_dm_email(
            db,
            conversation_id,
            direct_message_id,
            buyer_id,
            ParticipantRole::Buyer,
            &module_title,
            "Администрация Мир OpenCart",
            body,
            "ru",
        )
        .await;
        let _ = crate::services::author_notifications::enqueue_event(
            db,
            seller_id,
            crate::services::author_notifications::AuthorEventKind::Dm,
            Some(&format!("dm_staff:{direct_message_id}")),
            &format!("Сообщение администрации в диалоге по «{module_title}»"),
            &preview,
            &format!("/seller/messages/{conversation_id}"),
        )
        .await;
    }

    Ok(())
}

/// Handles an author's native Swipe/Reply in Telegram or MAX and inserts the message into site DM.
pub async fn process_messenger_dm_reply(
    state: &AppState,
    provider: &str,
    chat_id: i64,
    external_event_id: &str,
    reply_to_external_msg_id: &str,
    raw_text: &str,
) -> anyhow::Result<Option<(Uuid, String)>> {
    let body = sanitize_dm_text(raw_text, 2_000);
    if body.is_empty() {
        return Ok(None);
    }

    let origin = match provider {
        "telegram" => OriginChannel::Telegram,
        "max" => OriginChannel::Max,
        _ => return Ok(None),
    };

    let mut tx = state.db.begin().await?;

    // Atomic idempotency guard for webhook retries
    let claimed_id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO dm_bridge_inbound_events (channel, external_event_id, status)
         VALUES ($1, $2, 'rejected')
         ON CONFLICT (channel, external_event_id) DO NOTHING
         RETURNING id",
    )
    .bind(provider)
    .bind(external_event_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(event_row_id) = claimed_id else {
        return Ok(None);
    };

    // Verify both the outbound message binding AND that this chat_id still belongs to the author with replies enabled
    let binding: Option<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT b.conversation_id, b.seller_id, b.direct_message_id, m.title
         FROM author_notify_dm_bindings b
         JOIN conversations c ON c.id = b.conversation_id AND c.seller_id = b.seller_id
         JOIN modules m ON m.id = c.module_id
         JOIN author_notification_prefs p ON p.seller_id = b.seller_id
         WHERE b.provider = $1
           AND b.external_chat_id = $2
           AND b.external_message_id = $3
           AND b.expires_at > now()
           AND p.allow_tg_max_reply = true
           AND (
             ($1 = 'telegram' AND p.telegram_chat_id = $2)
             OR
             ($1 = 'max' AND p.max_chat_id = $2)
           )",
    )
    .bind(provider)
    .bind(chat_id)
    .bind(reply_to_external_msg_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((conversation_id, seller_id, parent_dm_id, module_title)) = binding else {
        sqlx::query(
            "UPDATE dm_bridge_inbound_events SET detail = 'binding_not_found_or_disabled' WHERE id = $1",
        )
        .bind(event_row_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(None);
    };

    let msg_id = insert_bridge_message(
        &mut tx,
        conversation_id,
        seller_id,
        &body,
        Some(parent_dm_id),
        origin,
    )
    .await?;

    sqlx::query(
        "UPDATE dm_bridge_inbound_events
         SET conversation_id = $2,
             direct_message_id = $3,
             participant_id = $4,
             status = 'delivered',
             detail = 'messenger_reply_ok'
         WHERE id = $1",
    )
    .bind(event_row_id)
    .bind(conversation_id)
    .bind(msg_id)
    .bind(seller_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    // Live WebSocket broadcast to open browser tabs + Email notification to Buyer
    state
        .chat_hub
        .publish_thread_message(conversation_id, msg_id, seller_id);
    notify_dm_realtime(state, conversation_id, seller_id, &body).await;
    let _ = dispatch_dm_counterparty_notifications(
        &state.db,
        conversation_id,
        msg_id,
        seller_id,
        origin,
        &body,
    )
    .await;

    Ok(Some((conversation_id, module_title)))
}

#[derive(Debug, Deserialize)]
pub struct InboundEmailPayload {
    pub message_id: Option<String>,
    pub recipient: String,
    pub sender: String,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub stripped_text: Option<String>,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub auth_verified: Option<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InboundEmailOutcome {
    Delivered { conversation_id: Uuid, message_id: Uuid },
    Duplicate,
    Rejected(&'static str),
}

/// Validates and ingests an inbound email reply from either a Buyer or an Author into site DM.
pub async fn ingest_inbound_email_reply(
    state: &AppState,
    payload: &InboundEmailPayload,
) -> anyhow::Result<InboundEmailOutcome> {
    let (reply_enabled, require_from_match): (bool, bool) = sqlx::query_as(
        "SELECT reply_enabled, require_from_match FROM dm_email_bridge_settings WHERE singleton = true",
    )
    .fetch_optional(&state.db)
    .await?
    .unwrap_or((false, true));

    if !reply_enabled {
        return Ok(InboundEmailOutcome::Rejected("email_reply_disabled"));
    }

    let Some(token) = extract_reply_token_from_address(&payload.recipient) else {
        return Ok(InboundEmailOutcome::Rejected("missing_or_invalid_reply_token"));
    };
    let Some(sender_email) = normalize_sender_email(&payload.sender) else {
        return Ok(InboundEmailOutcome::Rejected("invalid_sender_email"));
    };

    let fallback_plain = payload
        .html
        .as_deref()
        .map(html_to_plain_fallback)
        .unwrap_or_default();
    let raw_plain = payload.text.as_deref().unwrap_or(fallback_plain.as_str());
    let Some(body) = extract_email_reply_body(raw_plain, payload.stripped_text.as_deref()) else {
        return Ok(InboundEmailOutcome::Rejected("empty_reply_body"));
    };

    let token_digest = sha256(token.as_bytes());
    let event_key = payload
        .message_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            sha256(format!("{}:{}:{}", token_digest, sender_email, body).as_bytes())
        });

    let mut tx = state.db.begin().await?;

    let claimed_id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO dm_bridge_inbound_events (channel, external_event_id, status)
         VALUES ('email', $1, 'rejected')
         ON CONFLICT (channel, external_event_id) DO NOTHING
         RETURNING id",
    )
    .bind(&event_key)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(event_row_id) = claimed_id else {
        return Ok(InboundEmailOutcome::Duplicate);
    };

    let row: Option<(Uuid, Uuid, Uuid, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT t.id, t.conversation_id, t.participant_id, t.participant_role,
                CASE WHEN u.email_verified_at IS NOT NULL AND NOT u.is_anonymized THEN lower(btrim(u.email)) ELSE NULL END,
                (c.buyer_id = t.participant_id OR c.seller_id = t.participant_id) AS still_member
         FROM dm_email_reply_tokens t
         JOIN conversations c ON c.id = t.conversation_id
         JOIN users u ON u.id = t.participant_id
         WHERE t.token_hash = $1 AND t.expires_at > now()",
    )
    .bind(&token_digest)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((token_id, conversation_id, participant_id, _role, verified_email, still_member)) = row else {
        sqlx::query("UPDATE dm_bridge_inbound_events SET detail = 'token_expired_or_not_found' WHERE id = $1")
            .bind(event_row_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(InboundEmailOutcome::Rejected("token_expired_or_not_found"));
    };

    if !still_member {
        sqlx::query("UPDATE dm_bridge_inbound_events SET detail = 'not_participant' WHERE id = $1")
            .bind(event_row_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(InboundEmailOutcome::Rejected("not_participant"));
    }

    if require_from_match {
        let Some(expected) = verified_email else {
            sqlx::query("UPDATE dm_bridge_inbound_events SET detail = 'participant_email_unverified' WHERE id = $1")
                .bind(event_row_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(InboundEmailOutcome::Rejected("participant_email_unverified"));
        };
        if expected != sender_email {
            sqlx::query("UPDATE dm_bridge_inbound_events SET detail = 'sender_email_mismatch' WHERE id = $1")
                .bind(event_row_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(InboundEmailOutcome::Rejected("sender_email_mismatch"));
        }
    }

    let msg_id = insert_bridge_message(
        &mut tx,
        conversation_id,
        participant_id,
        &body,
        None,
        OriginChannel::Email,
    )
    .await?;

    sqlx::query("UPDATE dm_email_reply_tokens SET last_used_at = now() WHERE id = $1")
        .bind(token_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "UPDATE dm_bridge_inbound_events
         SET conversation_id = $2,
             direct_message_id = $3,
             participant_id = $4,
             status = 'delivered',
             detail = 'email_reply_ok'
         WHERE id = $1",
    )
    .bind(event_row_id)
    .bind(conversation_id)
    .bind(msg_id)
    .bind(participant_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    state
        .chat_hub
        .publish_thread_message(conversation_id, msg_id, participant_id);
    notify_dm_realtime(state, conversation_id, participant_id, &body).await;
    let _ = dispatch_dm_counterparty_notifications(
        &state.db,
        conversation_id,
        msg_id,
        participant_id,
        OriginChannel::Email,
        &body,
    )
    .await;

    Ok(InboundEmailOutcome::Delivered {
        conversation_id,
        message_id: msg_id,
    })
}

async fn insert_bridge_message(
    tx: &mut Transaction<'_, Postgres>,
    conversation_id: Uuid,
    sender_id: Uuid,
    body: &str,
    reply_to_message_id: Option<Uuid>,
    origin: OriginChannel,
) -> sqlx::Result<Uuid> {
    sqlx::query("UPDATE conversations SET updated_at = now() WHERE id = $1")
        .bind(conversation_id)
        .execute(&mut **tx)
        .await?;

    let quoted_excerpt: Option<String> = if let Some(parent_id) = reply_to_message_id {
        sqlx::query_scalar::<_, String>(
            "SELECT left(regexp_replace(body, E'[\\r\\n\\t]+', ' ', 'g'), 220)
             FROM direct_messages
             WHERE id = $1 AND conversation_id = $2",
        )
        .bind(parent_id)
        .bind(conversation_id)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        None
    };

    sqlx::query_scalar(
        "INSERT INTO direct_messages
             (conversation_id, sender_id, source_lang, body, reply_to_message_id, quoted_excerpt, origin_channel)
         VALUES ($1, $2, 'ru', $3, $4, $5, $6)
         RETURNING id",
    )
    .bind(conversation_id)
    .bind(sender_id)
    .bind(body)
    .bind(reply_to_message_id)
    .bind(quoted_excerpt)
    .bind(origin.as_str())
    .fetch_one(&mut **tx)
    .await
}

async fn process_email_job(state: &AppState) -> anyhow::Result<bool> {
    let settings: (bool, bool, String) = sqlx::query_as(
        "SELECT notify_enabled, reply_enabled, reply_address
         FROM dm_email_bridge_settings WHERE singleton = true",
    )
    .fetch_optional(&state.db)
    .await?
    .unwrap_or((false, false, String::new()));

    if !settings.0 {
        sqlx::query(
            "UPDATE dm_email_outbox
             SET state = 'skipped', last_error = 'disabled_by_admin'
             WHERE state = 'queued'",
        )
        .execute(&state.db)
        .await?;
        return Ok(false);
    }

    let job: Option<(Uuid, Uuid, Uuid, Uuid, String, String, String, String, String, String, Option<Uuid>, i32)> =
        sqlx::query_as(
            "WITH claim AS (
                SELECT
                    o.id,
                    o.conversation_id,
                    o.direct_message_id,
                    o.recipient_id,
                    o.recipient_role,
                    u.email,
                    o.module_title,
                    o.sender_name,
                    o.message_excerpt,
                    o.lang,
                    c.module_id
                FROM dm_email_outbox o
                JOIN users u ON u.id = o.recipient_id
                JOIN conversations c ON c.id = o.conversation_id
                WHERE o.state = 'queued'
                  AND o.run_at <= now()
                  AND u.email_verified_at IS NOT NULL
                  AND NOT u.is_anonymized
                  AND u.email IS NOT NULL
                ORDER BY o.run_at ASC, o.id ASC
                LIMIT 1
                FOR UPDATE OF o SKIP LOCKED
             )
             UPDATE dm_email_outbox o
             SET state = 'sending',
                 attempt_at = now(),
                 attempts = o.attempts + 1
             FROM claim x
             WHERE o.id = x.id
             RETURNING o.id, x.conversation_id, x.direct_message_id, x.recipient_id,
                       x.recipient_role, x.email, x.module_title, x.sender_name,
                       x.message_excerpt, x.lang, x.module_id, o.attempts",
        )
        .fetch_optional(&state.db)
        .await?;

    let Some((
        id,
        conversation_id,
        direct_message_id,
        recipient_id,
        recipient_role,
        recipient_email,
        module_title,
        sender_name,
        message_excerpt,
        lang,
        module_id,
        attempts,
    )) = job
    else {
        return Ok(false);
    };

    let target_path = if recipient_role == "seller" {
        format!("/seller/messages/{conversation_id}")
    } else if let Some(mid) = module_id {
        format!("/messages/module/{mid}")
    } else {
        "/account".to_owned()
    };

    let reply_to_override = if settings.1 {
        let raw_token = issue_token()?;
        if let Some(sub_addr) = build_reply_to_address(&settings.2, &raw_token) {
            let digest = sha256(raw_token.as_bytes());
            sqlx::query(
                "INSERT INTO dm_email_reply_tokens
                    (token_hash, conversation_id, participant_id, participant_role)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(&digest)
            .bind(conversation_id)
            .bind(recipient_id)
            .bind(&recipient_role)
            .execute(&state.db)
            .await?;
            Some(sub_addr)
        } else {
            None
        }
    } else {
        None
    };

    let send_res = mail::send_dm_notification(
        &state.config.primary_origin,
        &recipient_email,
        &lang,
        &module_title,
        &sender_name,
        &message_excerpt,
        &target_path,
        conversation_id,
        direct_message_id,
        reply_to_override.as_deref(),
    )
    .await;

    match send_res {
        Ok(()) => {
            sqlx::query(
                "UPDATE dm_email_outbox
                 SET state = 'sent', sent_at = now(), last_error = NULL
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .execute(&state.db)
            .await?;
        }
        Err(err) => {
            let next_state = if attempts >= 5 { "failed" } else { "queued" };
            let msg: String = err.to_string().chars().take(180).collect();
            sqlx::query(
                "UPDATE dm_email_outbox
                 SET state = $2,
                     last_error = $3,
                     run_at = now() + make_interval(secs => LEAST(3600, 30 * power(2, LEAST(attempts, 6))::int))
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .bind(next_state)
            .bind(msg)
            .execute(&state.db)
            .await?;
        }
    }

    Ok(true)
}

pub async fn email_worker(state: AppState) {
    let mut cleanup_tick: u32 = 0;
    loop {
        cleanup_tick = cleanup_tick.wrapping_add(1);
        if cleanup_tick % 300 == 0 {
            let _ = sqlx::query("DELETE FROM dm_email_reply_tokens WHERE expires_at < now() - interval '1 day'")
                .execute(&state.db)
                .await;
            let _ = sqlx::query("DELETE FROM author_notify_dm_bindings WHERE expires_at < now() - interval '1 day'")
                .execute(&state.db)
                .await;
            let _ = sqlx::query("DELETE FROM dm_email_outbox WHERE state IN ('sent', 'skipped') AND created_at < now() - interval '90 days'")
                .execute(&state.db)
                .await;
        }

        // Recover stale 'sending' rows
        let _ = sqlx::query(
            "UPDATE dm_email_outbox
             SET state = CASE WHEN attempts >= 5 THEN 'failed' ELSE 'queued' END,
                 run_at = now() + interval '1 minute'
             WHERE state = 'sending' AND attempt_at < now() - interval '10 minutes'",
        )
        .execute(&state.db)
        .await;

        match process_email_job(&state).await {
            Ok(true) => tokio::time::sleep(Duration::from_millis(150)).await,
            Ok(false) => tokio::time::sleep(Duration::from_secs(3)).await,
            Err(err) => {
                tracing::warn!(error = %err, "Ошибка фоновой отправки email-уведомлений ЛС");
                tokio::time::sleep(Duration::from_secs(6)).await;
            }
        }
    }
}

/// Fetches O(1) user unread counters via `user_unread_counters($1)` backed by Moka cache.
pub async fn load_user_unread_counters(
    state: &AppState,
    user_id: Uuid,
) -> Result<UserUnreadCounters, AppError> {
    let db = state.db.clone();
    state
        .cache
        .get_or_load_user_counters(user_id, move || async move {
            let row = sqlx::query_as::<_, (i64, i64, i64, i64)>(
                "SELECT c.dm_unread, c.forum_unread, c.exchange_active,
                        (SELECT count(*) FROM user_notifications
                         WHERE user_id = $1 AND read_at IS NULL AND dismissed_at IS NULL)
                 FROM user_unread_counters($1) c",
            )
            .bind(user_id)
            .fetch_one(&db)
            .await?;
            Ok(UserUnreadCounters {
                dm_unread: row.0,
                forum_unread: row.1,
                exchange_active: row.2,
                inbox_unread: row.3,
            })
        })
        .await
}

/// Invalidates cached counters for `user_id`, loads fresh counts, and emits `UserLiveEvent::UnreadSync`.
pub async fn push_user_unread_counters(state: &AppState, user_id: Uuid) {
    state.cache.invalidate_user_counters(user_id).await;
    if !state.chat_hub.is_user_live_online(user_id) {
        return;
    }
    if let Ok(counters) = load_user_unread_counters(state, user_id).await {
        state.chat_hub.publish_user_live(
            user_id,
            UserLiveEvent::UnreadSync {
                dm_unread: counters.dm_unread,
                forum_unread: counters.forum_unread,
                exchange_active: counters.exchange_active,
                inbox_unread: counters.inbox_unread,
            },
        );
    }
}

/// Invalidates recipient's cached unread counters and emits UnreadSync, InboxBump, and ToastNotice over `/ws/live`.
pub async fn notify_dm_realtime(
    state: &AppState,
    conversation_id: Uuid,
    sender_id: Uuid,
    raw_preview: &str,
) {
    let meta: Option<(Uuid, Uuid, Uuid, String, String, String)> = sqlx::query_as(
        "SELECT c.buyer_id,
                c.seller_id,
                c.module_id,
                m.title,
                to_char(c.updated_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'),
                coalesce((SELECT display_name FROM users WHERE id = $2), 'Пользователь')
         FROM conversations c
         JOIN modules m ON m.id = c.module_id
         WHERE c.id = $1",
    )
    .bind(conversation_id)
    .bind(sender_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    let Some((buyer_id, seller_id, module_id, module_title, updated_at, sender_name)) = meta
    else {
        return;
    };

    let recipients: Vec<(Uuid, String)> = if sender_id == buyer_id {
        vec![(seller_id, format!("/seller/messages/{conversation_id}"))]
    } else if sender_id == seller_id {
        vec![(buyer_id, format!("/messages/module/{module_id}"))]
    } else {
        vec![
            (buyer_id, format!("/messages/module/{module_id}")),
            (seller_id, format!("/seller/messages/{conversation_id}")),
        ]
    };

    let excerpt: String = raw_preview
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(140)
        .collect();

    let recipient_ids: Vec<Uuid> = recipients.iter().map(|(id, _)| *id).collect();
    let muted_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM dm_mutes WHERE conversation_id = $1 AND user_id = ANY($2)",
    )
    .bind(conversation_id)
    .bind(&recipient_ids)
    .fetch_all(&state.db)
    .await
    .unwrap_or_else(|_| recipient_ids.clone());

    for (recipient_id, href) in recipients {
        push_user_unread_counters(state, recipient_id).await;
        state.chat_hub.publish_user_live(
            recipient_id,
            UserLiveEvent::InboxBump {
                thread_id: conversation_id.to_string(),
                module_title: module_title.clone(),
                excerpt: excerpt.clone(),
                updated_at: updated_at.clone(),
                unread: true,
            },
        );
        if muted_ids.contains(&recipient_id) {
            continue;
        }
        crate::services::notifications_hub::dispatch_user(
            state,
            recipient_id,
            crate::services::notifications_hub::NotifyCategory::Messages,
            "info",
            &format!("Новое сообщение от {sender_name}: «{module_title}»"),
            &excerpt,
            &href,
            None,
            "high",
            &format!("dm-{conversation_id}"),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plus_token_from_various_recipient_headers() {
        assert_eq!(
            extract_reply_token_from_address("Мир OpenCart <reply+tok_AbC1234567890xyz@miropencart.ru>"),
            Some("tok_AbC1234567890xyz".to_owned())
        );
        assert_eq!(
            extract_reply_token_from_address("other@example.com, dm+xyz_9876543210abcdef@reply.miropencart.ru"),
            Some("xyz_9876543210abcdef".to_owned())
        );
        assert_eq!(extract_reply_token_from_address("reply+short@miropencart.ru"), None);
        assert_eq!(extract_reply_token_from_address("support@miropencart.ru"), None);
    }

    #[test]
    fn strips_russian_and_english_quoted_email_replies_cleanly() {
        let ru_mail = "Да, для ocStore 3.0.3.7 выберите ставку НДС 5%.\r\nПроверил у себя — всё работает.\r\n\r\n13.12.2026, 15:40, «Мир OpenCart» написал:\r\n> Новое сообщение по модулю...";
        assert_eq!(
            extract_email_reply_body(ru_mail, None).as_deref(),
            Some("Да, для ocStore 3.0.3.7 выберите ставку НДС 5%.\nПроверил у себя — всё работает.")
        );

        let en_mail = "Спасибо за быстрый ответ!\n\nOn Sun, Dec 13, 2026 at 5:10 PM Mir OpenCart wrote:\n> previous text";
        assert_eq!(
            extract_email_reply_body(en_mail, None).as_deref(),
            Some("Спасибо за быстрый ответ!")
        );

        let sig_mail = "Пришлите доступ к админке тестового сайта.\n-- \nС уважением, Александр\nОтправлено с iPhone";
        assert_eq!(
            extract_email_reply_body(sig_mail, None).as_deref(),
            Some("Пришлите доступ к админке тестового сайта.")
        );

        let only_quote = "> цитата\n> ещё цитата";
        assert_eq!(extract_email_reply_body(only_quote, None), None);
    }

    #[test]
    fn builds_subaddressed_reply_to_email() {
        assert_eq!(
            build_reply_to_address("reply@miropencart.ru", "tok_123456"),
            Some("reply+tok_123456@miropencart.ru".to_owned())
        );
        assert_eq!(
            build_reply_to_address("", "tok_123456"),
            None
        );
    }
}
