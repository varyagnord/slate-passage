use crate::{
    services::{oauth_secret, signature_crypto::sha256},
    state::AppState,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::{sync::OnceLock, time::Duration};
use tokio::sync::OnceCell;
use uuid::Uuid;

pub const MAX_API: &str = "https://platform-api2.max.ru";
pub const TG_API: &str = "https://api.telegram.org";

pub const PROVIDERS: [&str; 2] = ["telegram", "max"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorEventKind {
    Sale,
    Dm,
    Review,
    ForumTopic,
    Payout,
    Moderation,
    Test,
}

impl AuthorEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sale => "sale",
            Self::Dm => "dm",
            Self::Review => "review",
            Self::ForumTopic => "forum_topic",
            Self::Payout => "payout",
            Self::Moderation => "moderation",
            Self::Test => "test",
        }
    }

    pub fn pref_column(self) -> Option<&'static str> {
        match self {
            Self::Sale => Some("notify_sales"),
            Self::Dm => Some("notify_dm"),
            Self::Review => Some("notify_reviews"),
            Self::ForumTopic => Some("notify_forum"),
            Self::Payout => Some("notify_payouts"),
            Self::Moderation => Some("notify_moderation"),
            Self::Test => None,
        }
    }

    pub fn bypasses_quiet_hours(self) -> bool {
        matches!(self, Self::Test | Self::Moderation | Self::Payout)
    }
}

pub fn valid_provider(provider: &str) -> bool {
    matches!(provider, "telegram" | "max")
}

pub fn token_purpose(provider: &str) -> String {
    format!("author-notify/{provider}")
}

pub fn open_token(provider: &str, bytes: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(oauth_secret::open(
        bytes,
        &token_purpose(provider),
    )?)?)
}

pub fn seal_token(provider: &str, token: &str) -> anyhow::Result<Vec<u8>> {
    oauth_secret::seal(token.as_bytes(), &token_purpose(provider))
}

static TG_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static MAX_HTTP_CLIENT: OnceCell<reqwest::Client> = OnceCell::const_new();

pub async fn build_http_client(state: &AppState, provider: &str) -> anyhow::Result<reqwest::Client> {
    if provider == "max" {
        let client = MAX_HTTP_CLIENT
            .get_or_try_init(|| async {
                let mut builder = reqwest::Client::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .pool_max_idle_per_host(8)
                    .pool_idle_timeout(Duration::from_secs(90))
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(12));
                if let Some(pem) = sqlx::query_scalar::<_, String>(
                    "SELECT pem_body FROM russian_ca_certificates
                     WHERE id = 'russian_trusted_root_ca' AND sha256 = $1",
                )
                .bind(std::env::var("SBER_ROOT_CA_SHA256").unwrap_or_default())
                .fetch_optional(&state.db)
                .await?
                {
                    builder = builder
                        .tls_certs_merge([reqwest::Certificate::from_pem(pem.as_bytes())?]);
                }
                Ok::<reqwest::Client, anyhow::Error>(builder.build()?)
            })
            .await?;
        return Ok(client.clone());
    }

    if let Some(cached) = TG_HTTP_CLIENT.get() {
        return Ok(cached.clone());
    }
    let built = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .build()?;
    let _ = TG_HTTP_CLIENT.set(built.clone());
    Ok(TG_HTTP_CLIENT.get().cloned().unwrap_or(built))
}

/// Computes Moscow time (UTC+3) deferral seconds if quiet hours are active for this author.
pub fn quiet_hours_defer_sql(bypasses_quiet: bool) -> &'static str {
    if bypasses_quiet {
        "now()"
    } else {
        "CASE
           WHEN p.quiet_hours_enabled AND (
             (p.quiet_start_hour < p.quiet_end_hour
               AND extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int >= p.quiet_start_hour
               AND extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int < p.quiet_end_hour)
             OR
             (p.quiet_start_hour > p.quiet_end_hour
               AND (extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int >= p.quiet_start_hour
                    OR extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int < p.quiet_end_hour))
           )
           THEN (
             date_trunc('day', now() AT TIME ZONE 'Europe/Moscow')
             + CASE
                 WHEN extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int >= p.quiet_end_hour
                 THEN interval '1 day'
                 ELSE interval '0 day'
               END
             + make_interval(hours => p.quiet_end_hour)
           ) AT TIME ZONE 'Europe/Moscow'
           ELSE now()
         END"
    }
}

fn sanitize_text(input: &str, max_chars: usize) -> String {
    input
        .chars()
        .filter(|&c| !c.is_control() || c == '\n')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Enqueue a notification for a single author across all enabled & linked messenger channels (Telegram, MAX).
pub async fn enqueue_event(
    db: &PgPool,
    seller_id: Uuid,
    kind: AuthorEventKind,
    dedupe_key: Option<&str>,
    title: &str,
    body: &str,
    target_path: &str,
) -> anyhow::Result<u64> {
    let clean_title = sanitize_text(title, 180);
    let clean_body = sanitize_text(body, 1200);
    let clean_path = if target_path.starts_with('/') && !target_path.starts_with("//") {
        target_path
    } else {
        "/seller/modules"
    };
    let pref_gate = match kind.pref_column() {
        Some(col) => format!("AND p.{col} = true"),
        None => String::new(),
    };
    let run_at_expr = quiet_hours_defer_sql(kind.bypasses_quiet_hours());

    let sql = format!(
        "INSERT INTO author_notify_outbox
            (seller_id, provider, event_kind, dedupe_key, title, body, target_path, run_at)
         SELECT
            p.seller_id,
            c.provider,
            $2,
            $3,
            $4,
            $5,
            $6,
            {run_at_expr}
         FROM author_notification_prefs p
         JOIN author_notify_channels c
           ON c.enabled = true
          AND c.token_cipher IS NOT NULL
         WHERE p.seller_id = $1
           {pref_gate}
           AND (
             (c.provider = 'telegram' AND p.telegram_enabled = true AND p.telegram_chat_id IS NOT NULL)
             OR
             (c.provider = 'max' AND p.max_enabled = true AND p.max_chat_id IS NOT NULL)
           )
         ON CONFLICT (seller_id, provider, dedupe_key) WHERE dedupe_key IS NOT NULL
         DO NOTHING"
    );

    let res = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(seller_id)
        .bind(kind.as_str())
        .bind(dedupe_key)
        .bind(clean_title)
        .bind(clean_body)
        .bind(clean_path)
        .execute(db)
        .await?;

    Ok(res.rows_affected())
}

/// Transactional enqueue for paid orders inside `complete_payment`.
pub async fn enqueue_order_paid_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> sqlx::Result<()> {
    let run_at_expr = quiet_hours_defer_sql(false);
    let sql = format!(
        "WITH seller_orders AS (
            SELECT
                i.seller_id,
                string_agg(DISTINCT m.title, ', ' ORDER BY m.title) AS modules_list,
                sum(i.qty)::int AS total_qty,
                sum(i.seller_net_kopecks)::bigint AS net_kopecks
            FROM order_items i
            JOIN modules m ON m.id = i.module_id
            WHERE i.order_id = $1 AND i.seller_id IS NOT NULL
            GROUP BY i.seller_id
         )
         INSERT INTO author_notify_outbox
            (seller_id, provider, event_kind, dedupe_key, title, body, target_path, run_at)
         SELECT
            s.seller_id,
            c.provider,
            'sale',
            'order:' || $1::text,
            'Новая продажа на Мир OpenCart',
            'Модуль: ' || left(s.modules_list, 220)
              || E'\\nЛицензий: ' || s.total_qty::text
              || E'\\nВаше начисление: ' || to_char(s.net_kopecks / 100.0, 'FM999999990.00') || ' ₽',
            '/seller/payouts',
            {run_at_expr}
         FROM seller_orders s
         JOIN author_notification_prefs p ON p.seller_id = s.seller_id
         JOIN author_notify_channels c
           ON c.enabled = true
          AND c.token_cipher IS NOT NULL
         WHERE p.notify_sales = true
           AND (
             (c.provider = 'telegram' AND p.telegram_enabled = true AND p.telegram_chat_id IS NOT NULL)
             OR
             (c.provider = 'max' AND p.max_enabled = true AND p.max_chat_id IS NOT NULL)
           )
         ON CONFLICT (seller_id, provider, dedupe_key) WHERE dedupe_key IS NOT NULL
         DO NOTHING"
    );

    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(order_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Enqueue a single test ping for a specific provider (admin-enabled & author-linked).
pub async fn enqueue_test_ping(
    db: &PgPool,
    seller_id: Uuid,
    provider: &str,
) -> anyhow::Result<bool> {
    if !valid_provider(provider) {
        return Ok(false);
    }
    let label = if provider == "telegram" {
        "Telegram"
    } else {
        "MAX"
    };
    let res = sqlx::query(
        "INSERT INTO author_notify_outbox
            (seller_id, provider, event_kind, title, body, target_path, run_at)
         SELECT
            p.seller_id,
            c.provider,
            'test',
            $3,
            $4,
            '/seller/notifications',
            now()
         FROM author_notification_prefs p
         JOIN author_notify_channels c
           ON c.provider = $2
          AND c.enabled = true
          AND c.token_cipher IS NOT NULL
         WHERE p.seller_id = $1
           AND (
             (c.provider = 'telegram' AND p.telegram_chat_id IS NOT NULL)
             OR
             (c.provider = 'max' AND p.max_chat_id IS NOT NULL)
           )",
    )
    .bind(seller_id)
    .bind(provider)
    .bind(format!("Тестовое уведомление ({label})"))
    .bind("Связка Мир OpenCart работает! Вы будете получать сюда уведомления о продажах, сообщениях покупателей, отзывах и вопросах на форуме.")
    .execute(db)
    .await?;

    Ok(res.rows_affected() == 1)
}

/// Atomically consume a 15-minute deep-link code received via Telegram or MAX webhook in private chat.
pub async fn consume_link_code(
    db: &PgPool,
    provider: &str,
    raw_code: &str,
    chat_id: i64,
    user_id: Option<i64>,
    handle: &str,
) -> anyhow::Result<Option<Uuid>> {
    if !valid_provider(provider) || raw_code.len() < 12 || raw_code.len() > 96 {
        return Ok(None);
    }
    let code_hash = sha256(raw_code.as_bytes());
    let clean_handle = sanitize_text(handle, 80);

    let mut tx = db.begin().await?;
    let seller_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE author_notify_link_codes
         SET consumed_at = now()
         WHERE provider = $1
           AND code_hash = $2
           AND consumed_at IS NULL
           AND expires_at > now()
         RETURNING seller_id",
    )
    .bind(provider)
    .bind(&code_hash)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(seller_id) = seller_id else {
        return Ok(None);
    };

    if provider == "telegram" {
        sqlx::query(
            "INSERT INTO author_notification_prefs
                (seller_id, telegram_enabled, telegram_chat_id, telegram_handle, telegram_linked_at, updated_at)
             VALUES ($1, true, $2, $3, now(), now())
             ON CONFLICT (seller_id) DO UPDATE SET
                telegram_enabled = true,
                telegram_chat_id = EXCLUDED.telegram_chat_id,
                telegram_handle = EXCLUDED.telegram_handle,
                telegram_linked_at = now(),
                updated_at = now()",
        )
        .bind(seller_id)
        .bind(chat_id)
        .bind(&clean_handle)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO author_notification_prefs
                (seller_id, max_enabled, max_chat_id, max_user_id, max_handle, max_linked_at, updated_at)
             VALUES ($1, true, $2, $3, $4, now(), now())
             ON CONFLICT (seller_id) DO UPDATE SET
                max_enabled = true,
                max_chat_id = EXCLUDED.max_chat_id,
                max_user_id = EXCLUDED.max_user_id,
                max_handle = EXCLUDED.max_handle,
                max_linked_at = now(),
                updated_at = now()",
        )
        .bind(seller_id)
        .bind(chat_id)
        .bind(user_id)
        .bind(&clean_handle)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(Some(seller_id))
}

/// Formats outbound message text for Telegram and MAX with reply hint for DM and canonical portal link.
pub fn format_message_text(
    origin: &url::Url,
    event_kind: &str,
    title: &str,
    body: &str,
    target_path: &str,
) -> String {
    let mut text = String::new();
    text.push_str(title);
    if !body.is_empty() {
        text.push_str("\n\n");
        text.push_str(body);
    }
    if event_kind == "dm" {
        text.push_str("\n\n💬 Чтобы ответить покупателю прямо из мессенджера — нажмите «Ответить» (Reply) на это сообщение.");
    }
    if let Ok(full_url) = origin.join(target_path) {
        text.push_str("\n\nОткрыть в кабинете: ");
        text.push_str(full_url.as_str());
    }
    text.chars().take(3600).collect()
}

pub async fn send_direct_message(
    state: &AppState,
    provider: &str,
    token: &str,
    chat_id: i64,
    text: &str,
) -> anyhow::Result<DeliveryOutcome> {
    let http = build_http_client(state, provider).await?;
    let req = if provider == "telegram" {
        http.post(format!("{TG_API}/bot{token}/sendMessage"))
            .json(&json!({
                "chat_id": chat_id,
                "text": text,
                "disable_web_page_preview": true
            }))
    } else {
        http.post(format!("{MAX_API}/messages"))
            .query(&[("chat_id", chat_id)])
            .header("Authorization", token)
            .json(&json!({ "text": text }))
    };

    match req.send().await {
        Ok(resp) if resp.status() == StatusCode::TOO_MANY_REQUESTS => {
            Ok(DeliveryOutcome::Retry("HTTP 429 rate limit".into()))
        }
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(v) if provider == "telegram" && v["ok"] == true => {
                let ext_id = v["result"]["message_id"].as_i64().map(|id| id.to_string());
                Ok(DeliveryOutcome::Sent {
                    external_message_id: ext_id,
                })
            }
            Ok(v) if provider == "max" && v.pointer("/message/body/mid").is_some() => {
                let ext_id = v
                    .pointer("/message/body/mid")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Ok(DeliveryOutcome::Sent {
                    external_message_id: ext_id,
                })
            }
            Ok(v) => Ok(DeliveryOutcome::Failed(
                v["description"]
                    .as_str()
                    .or(v["message"].as_str())
                    .unwrap_or("Unexpected API response")
                    .chars()
                    .take(180)
                    .collect(),
            )),
            Err(_) => Ok(DeliveryOutcome::Retry("Invalid JSON response".into())),
        },
        Ok(resp) if resp.status().is_client_error() => {
            let status = resp.status().as_u16();
            Ok(DeliveryOutcome::Failed(format!("HTTP {status} client error")))
        }
        Ok(resp) => Ok(DeliveryOutcome::Retry(format!(
            "HTTP {} upstream error",
            resp.status().as_u16()
        ))),
        Err(e) if e.is_connect() || e.is_timeout() => {
            Ok(DeliveryOutcome::Retry("Network timeout/connect error".into()))
        }
        Err(_) => Ok(DeliveryOutcome::Retry("Transport failure".into())),
    }
}

pub enum DeliveryOutcome {
    Sent { external_message_id: Option<String> },
    Retry(String),
    Failed(String),
}

async fn process_one(state: &AppState) -> anyhow::Result<bool> {
    // 1. Immediately mark queued rows whose channel was disabled by Admin as skipped
    sqlx::query(
        "UPDATE author_notify_outbox o
         SET state = 'skipped',
             last_error = 'disabled_by_admin'
         FROM author_notify_channels c
         WHERE o.provider = c.provider
           AND o.state = 'queued'
           AND (c.enabled = false OR c.token_cipher IS NULL)",
    )
    .execute(&state.db)
    .await?;

    // 2. Claim one ready notification with SKIP LOCKED
    let job: Option<(Uuid, Uuid, String, i64, Vec<u8>, String, Option<String>, String, String, String, i32)> =
        sqlx::query_as(
            "WITH claim AS (
                SELECT
                    o.id,
                    o.seller_id,
                    o.provider,
                    CASE WHEN o.provider = 'telegram' THEN p.telegram_chat_id ELSE p.max_chat_id END AS chat_id,
                    c.token_cipher,
                    o.event_kind,
                    o.dedupe_key,
                    o.title,
                    o.body,
                    o.target_path
                FROM author_notify_outbox o
                JOIN author_notify_channels c
                  ON c.provider = o.provider
                 AND c.enabled = true
                 AND c.token_cipher IS NOT NULL
                JOIN author_notification_prefs p
                  ON p.seller_id = o.seller_id
                WHERE o.state = 'queued'
                  AND o.run_at <= now()
                  AND (
                    (o.provider = 'telegram' AND p.telegram_chat_id IS NOT NULL AND (p.telegram_enabled OR o.event_kind = 'test'))
                    OR
                    (o.provider = 'max' AND p.max_chat_id IS NOT NULL AND (p.max_enabled OR o.event_kind = 'test'))
                  )
                ORDER BY o.run_at ASC, o.id ASC
                LIMIT 1
                FOR UPDATE OF o SKIP LOCKED
             )
             UPDATE author_notify_outbox o
             SET state = 'sending',
                 attempt_at = now(),
                 attempts = o.attempts + 1
             FROM claim x
             WHERE o.id = x.id
             RETURNING o.id, x.seller_id, x.provider, x.chat_id, x.token_cipher, x.event_kind, x.dedupe_key, x.title, x.body, x.target_path, o.attempts",
        )
        .fetch_optional(&state.db)
        .await?;

    let Some((id, seller_id, provider, chat_id, sealed, event_kind, dedupe_key, title, body, target_path, attempts)) =
        job
    else {
        return Ok(false);
    };

    let token = match open_token(&provider, &sealed) {
        Ok(t) => t,
        Err(_) => {
            sqlx::query(
                "UPDATE author_notify_outbox
                 SET state = 'failed', last_error = 'Token decrypt failed'
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .execute(&state.db)
            .await?;
            return Ok(true);
        }
    };

    let text = format_message_text(&state.config.primary_origin, &event_kind, &title, &body, &target_path);
    let full_url = format!(
        "{}/{}",
        state.config.primary_origin.as_str().trim_end_matches('/'),
        target_path.trim_start_matches('/')
    );
    let buttons = build_outbox_buttons(state, &provider, seller_id, chat_id, &event_kind, dedupe_key.as_deref(), &full_url).await;
    let outcome = if buttons.is_empty() {
        send_direct_message(state, &provider, &token, chat_id, &text).await?
    } else {
        crate::services::messenger_buttons::send_interactive_message(
            state, &provider, &token, chat_id, &text, &buttons,
        )
        .await?
    };

    match outcome {
        DeliveryOutcome::Sent { external_message_id } => {
            sqlx::query(
                "UPDATE author_notify_outbox
                 SET state = 'sent', sent_at = now(), last_error = NULL
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .execute(&state.db)
            .await?;

            if event_kind == "dm"
                && let Some(ext_mid) = external_message_id
                && let Some(raw_dm_id) = dedupe_key.as_deref().and_then(|k| k.strip_prefix("dm:"))
                && let Ok(dm_msg_id) = Uuid::parse_str(raw_dm_id)
            {
                let _ = crate::services::dm_bridge::record_messenger_dm_binding(
                    &state.db,
                    &provider,
                    chat_id,
                    &ext_mid,
                    dm_msg_id,
                )
                .await;
            }
        }
        DeliveryOutcome::Retry(err) => {
            let next_state = if attempts >= 5 { "failed" } else { "queued" };
            sqlx::query(
                "UPDATE author_notify_outbox
                 SET state = $2,
                     last_error = $3,
                     run_at = now() + make_interval(secs => LEAST(3600, 30 * power(2, LEAST(attempts, 6))::int))
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .bind(next_state)
            .bind(&err)
            .execute(&state.db)
            .await?;
        }
        DeliveryOutcome::Failed(err) => {
            sqlx::query(
                "UPDATE author_notify_outbox
                 SET state = 'failed', last_error = $2
                 WHERE id = $1 AND state = 'sending'",
            )
            .bind(id)
            .bind(&err)
            .execute(&state.db)
            .await?;
        }
    }

    Ok(true)
}

async fn build_outbox_buttons(
    state: &AppState,
    provider: &str,
    seller_id: Uuid,
    chat_id: i64,
    event_kind: &str,
    dedupe_key: Option<&str>,
    full_url: &str,
) -> crate::services::messenger_buttons::ButtonMatrix {
    use crate::services::messenger_buttons::{InlineButton, issue_action_token};

    let mut rows = Vec::new();
    match event_kind {
        "domain_transfer" => {
            if let Some(req_id) = dedupe_key
                .and_then(|k| k.strip_prefix("domain_transfer:"))
                .and_then(|raw| Uuid::parse_str(raw).ok())
            {
                let ok_tok = issue_action_token(
                    state, provider, "seller", Some(seller_id), None, chat_id,
                    "lic_transfer_approve", req_id, 1, false, serde_json::json!({}),
                ).await.ok();
                let no_tok = issue_action_token(
                    state, provider, "seller", Some(seller_id), None, chat_id,
                    "lic_transfer_reject", req_id, 1, true, serde_json::json!({}),
                ).await.ok();
                let mut action_row = Vec::new();
                if let Some(p) = ok_tok {
                    action_row.push(InlineButton::Callback {
                        text: "✅ Одобрить перенос".into(),
                        payload: p,
                        intent: "positive",
                    });
                }
                if let Some(p) = no_tok {
                    action_row.push(InlineButton::Callback {
                        text: "❌ Отклонить".into(),
                        payload: p,
                        intent: "negative",
                    });
                }
                if !action_row.is_empty() {
                    rows.push(action_row);
                }
            }
        }
        "webhook_failed" => {
            if let Some(del_id) = dedupe_key
                .and_then(|k| k.strip_prefix("webhook:"))
                .and_then(|raw| Uuid::parse_str(raw).ok())
                && let Ok(retry_tok) = issue_action_token(
                    state, provider, "seller", Some(seller_id), None, chat_id,
                    "seller_webhook_retry", del_id, 1, false, serde_json::json!({}),
                ).await
            {
                rows.push(vec![InlineButton::Callback {
                    text: "🔄 Повторить вебхук".into(),
                    payload: retry_tok,
                    intent: "default",
                }]);
            }
        }
        "dm" => {
            rows.push(vec![InlineButton::Link {
                text: "💬 Открыть диалог на сайте".into(),
                url: full_url.to_owned(),
            }]);
            return rows;
        }
        "sale" => {
            rows.push(vec![InlineButton::Link {
                text: "💳 Открыть заказ и лицензию".into(),
                url: full_url.to_owned(),
            }]);
            return rows;
        }
        "review" => {
            rows.push(vec![InlineButton::Link {
                text: "⭐ Ответить на отзыв".into(),
                url: full_url.to_owned(),
            }]);
            return rows;
        }
        _ => {}
    }

    if !full_url.is_empty() && event_kind != "test" {
        rows.push(vec![InlineButton::Link {
            text: "↗ Открыть в кабинете".into(),
            url: full_url.to_owned(),
        }]);
    }
    rows
}

pub async fn worker(state: AppState) {
    let mut cleanup_tick: u32 = 0;
    let mut listener = sqlx::postgres::PgListener::connect(&state.config.database_url).await.ok();
    if let Some(ref mut l) = listener {
        let _ = l.listen("messenger_outbox").await;
    }

    loop {
        cleanup_tick = cleanup_tick.wrapping_add(1);
        if cleanup_tick % 300 == 0 {
            let _ = sqlx::query(
                "DELETE FROM author_notify_link_codes WHERE expires_at < now() - interval '1 day'",
            )
            .execute(&state.db)
            .await;
            let _ = sqlx::query(
                "DELETE FROM author_notify_outbox
                 WHERE state IN ('sent', 'skipped') AND created_at < now() - interval '90 days'",
            )
            .execute(&state.db)
            .await;
        }

        let has_enabled = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(
                SELECT 1 FROM author_notify_channels
                WHERE enabled = true AND token_cipher IS NOT NULL
             )",
        )
        .fetch_one(&state.db)
        .await
        .unwrap_or(false);

        if has_enabled {
            // Reclaim stale 'sending' rows older than 10 minutes
            let _ = sqlx::query(
                "UPDATE author_notify_outbox
                 SET state = CASE WHEN attempts >= 5 THEN 'failed' ELSE 'queued' END,
                     run_at = now() + interval '1 minute'
                 WHERE state = 'sending' AND attempt_at < now() - interval '10 minutes'",
            )
            .execute(&state.db)
            .await;

            // Burst-drain up to 16 queued notifications per wake without idle polling overhead
            let mut drained = 0usize;
            while drained < 16 {
                match process_one(&state).await {
                    Ok(true) => {
                        drained += 1;
                        tokio::time::sleep(Duration::from_millis(80)).await;
                    }
                    Ok(false) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "Ошибка фоновой доставки уведомлений авторам");
                        break;
                    }
                }
            }

            if drained < 16 {
                if let Some(ref mut l) = listener {
                    let wait = tokio::time::timeout(Duration::from_secs(4), l.recv()).await;
                    if matches!(wait, Ok(Err(_))) {
                        listener = sqlx::postgres::PgListener::connect(&state.config.database_url).await.ok();
                        if let Some(ref mut nl) = listener {
                            let _ = nl.listen("messenger_outbox").await;
                        }
                    }
                } else {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        } else {
            // Even when both channels are disabled, flush any lingering queued rows as skipped
            let _ = sqlx::query(
                "UPDATE author_notify_outbox o
                 SET state = 'skipped', last_error = 'disabled_by_admin'
                 FROM author_notify_channels c
                 WHERE o.provider = c.provider
                   AND o.state = 'queued'
                   AND (c.enabled = false OR c.token_cipher IS NULL)",
            )
            .execute(&state.db)
            .await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
}
