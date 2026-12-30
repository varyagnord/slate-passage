use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        auth::issue_token,
        author_notifications::{
            self, MAX_API, TG_API, build_http_client, consume_link_code, open_token, seal_token,
            send_direct_message, valid_provider,
        },
        dm_bridge::{self, InboundEmailOutcome, InboundEmailPayload},
        mail,
        signature_crypto::sha256,
    },
    state::AppState,
};
use axum::{
    Form, Json,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::author_notifications::{
    AdminEmailBridgeView, AdminNotificationsTemplate, AdminNotifyChannelRow, AdminNotifyOutboxRow,
    SellerNotificationsTemplate, SellerNotifyChannelCard, SellerNotifyHistoryRow,
};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use uuid::Uuid;

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.into())
}

fn provider_label(provider: &str) -> &'static str {
    if provider == "telegram" {
        "Telegram"
    } else {
        "MAX"
    }
}

fn check_provider(provider: &str) -> Result<(), AppError> {
    if valid_provider(provider) {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct NoticeQuery {
    notice: String,
}

fn private_page(inner: impl IntoResponse) -> Response {
    let mut resp = super::visitor::no_store(inner);
    resp.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    resp
}

// ============================================================================
// ADMIN ROUTES (/admin/notifications)
// ============================================================================

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(actor): Extension<AdminSession>,
    Query(q): Query<NoticeQuery>,
) -> Result<impl IntoResponse, AppError> {
    let channel_rows: Vec<(String, bool, String, bool, Uuid, Option<String>, i64, i64, i64, i64)> =
        sqlx::query_as(
            "SELECT
                c.provider,
                c.enabled,
                c.bot_username,
                (c.token_cipher IS NOT NULL) AS has_token,
                c.generation,
                CASE WHEN c.token_cipher IS NOT NULL AND c.verified_at IS NULL THEN coalesce(c.last_error,'Подключение ещё не проверено') ELSE c.last_error END,
                CASE WHEN c.provider = 'telegram'
                  THEN (SELECT count(*) FROM author_notification_prefs WHERE telegram_chat_id IS NOT NULL)
                  ELSE (SELECT count(*) FROM author_notification_prefs WHERE max_chat_id IS NOT NULL)
                END AS linked_authors,
                (SELECT count(*) FROM author_notify_outbox o WHERE o.provider = c.provider AND o.state = 'sent' AND o.sent_at >= now() - interval '24 hours') AS sent_24h,
                (SELECT count(*) FROM author_notify_outbox o WHERE o.provider = c.provider AND o.state = 'queued') AS queued_count,
                (SELECT count(*) FROM author_notify_outbox o WHERE o.provider = c.provider AND o.state = 'failed' AND o.created_at >= now() - interval '7 days') AS failed_count
             FROM author_notify_channels c
             ORDER BY (c.token_cipher IS NOT NULL) DESC, CASE WHEN c.provider = 'telegram' THEN 0 ELSE 1 END",
        )
        .fetch_all(&state.db)
        .await?;

    let channels = channel_rows
        .into_iter()
        .map(
            |(
                provider,
                enabled,
                bot_username,
                has_token,
                generation,
                last_error,
                linked_authors,
                sent_24h,
                queued_count,
                failed_count,
            )| AdminNotifyChannelRow {
                label: provider_label(&provider).to_owned(),
                provider,
                enabled,
                bot_username,
                has_token,
                generation: generation.to_string(),
                linked_authors,
                sent_24h,
                queued_count,
                failed_count,
                last_error: last_error.unwrap_or_default(),
            },
        )
        .collect();

    let email_row: (bool, bool, String, bool, i64, i64, i64) = sqlx::query_as(
        "SELECT
            s.notify_enabled,
            s.reply_enabled,
            s.reply_address,
            s.require_from_match,
            (SELECT count(*) FROM dm_email_outbox WHERE state = 'sent' AND sent_at >= now() - interval '24 hours'),
            (SELECT count(*) FROM dm_bridge_inbound_events WHERE status = 'delivered' AND created_at >= now() - interval '24 hours'),
            (SELECT count(*) FROM dm_email_outbox WHERE state = 'failed' AND created_at >= now() - interval '7 days')
         FROM dm_email_bridge_settings s
         WHERE s.singleton = true",
    )
    .fetch_optional(&state.db)
    .await?
    .unwrap_or((true, true, String::new(), true, 0, 0, 0));

    let email_bridge = AdminEmailBridgeView {
        notify_enabled: email_row.0,
        reply_enabled: email_row.1,
        reply_address: if email_row.2.is_empty() {
            std::env::var("DM_REPLY_ADDRESS").unwrap_or_default()
        } else {
            email_row.2
        },
        require_from_match: email_row.3,
        webhook_secret_configured: std::env::var("DM_INBOUND_WEBHOOK_SECRET")
            .ok()
            .is_some_and(|v| v.trim().len() >= 16),
        sent_24h: email_row.4,
        replies_24h: email_row.5,
        failed_count: email_row.6,
    };

    let outbox_rows: Vec<(
        Uuid,
        String,
        String,
        String,
        String,
        String,
        i32,
        String,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT
                o.id,
                o.provider,
                coalesce(u.display_name, 'Автор') AS seller_name,
                o.event_kind,
                o.title,
                o.state,
                o.attempts,
                to_char(o.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS created_at,
                o.last_error
             FROM author_notify_outbox o
             LEFT JOIN users u ON u.id = o.seller_id
             ORDER BY o.created_at DESC
             LIMIT 40",
    )
    .fetch_all(&state.db)
    .await?;

    let outbox = outbox_rows
        .into_iter()
        .map(
            |(
                id,
                provider,
                seller_name,
                event_kind,
                title,
                state,
                attempts,
                created_at,
                last_error,
            )| {
                AdminNotifyOutboxRow {
                    id: id.to_string(),
                    provider,
                    seller_name,
                    event_kind,
                    title,
                    state,
                    attempts,
                    created_at,
                    last_error: last_error.unwrap_or_default(),
                }
            },
        )
        .collect();

    let is_owner = actor.user_id == super::admin_access::OWNER && actor.fresh;
    Ok(super::visitor::no_store(HtmlTemplate(
        AdminNotificationsTemplate {
            lang,
            channels,
            email_bridge,
            outbox,
            notice: q.notice,
            is_owner,
        },
    )))
}

#[derive(Deserialize)]
pub struct AdminToggleForm {
    generation: Uuid,
    enabled: String,
}

/// Instant admin master kill-switch to enable or disable Telegram or MAX notifications platform-wide.
pub async fn admin_toggle(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminToggleForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    check_provider(&provider)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }
    let enable = matches!(form.enabled.as_str(), "1" | "true" | "on");
    let next_gen = Uuid::now_v7();

    let mut tx = state.db.begin().await?;
    let changed = sqlx::query(
        "UPDATE author_notify_channels
         SET enabled = $2, generation = $3, updated_at = now()
         WHERE provider = $1 AND generation = $4",
    )
    .bind(&provider)
    .bind(enable)
    .bind(next_gen)
    .bind(form.generation)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    if changed != 1 {
        return Err(AppError::EditConflict);
    }

    if !enable {
        sqlx::query(
            "UPDATE author_notify_outbox
             SET state = 'skipped', last_error = 'disabled_by_admin'
             WHERE provider = $1 AND state = 'queued'",
        )
        .bind(&provider)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    let notice = if enable { "toggled_on" } else { "toggled_off" };
    if headers.contains_key("hx-request") {
        let label = provider_label(&provider);
        let msg = if enable {
            format!("Канал {label} включён.")
        } else {
            format!("Канал {label} отключён. Исходящая очередь приостановлена.")
        };
        let next_enabled_val = if enable { "0" } else { "1" };
        let btn_class = if enable {
            "secondary-button whitespace-nowrap shrink-0"
        } else {
            "primary-button whitespace-nowrap shrink-0"
        };
        let btn_text = if enable {
            format!("Отключить {label}")
        } else {
            format!("Включить {label}")
        };
        let form_html = format!(
            "<form method=\"post\" action=\"/admin/notifications/channels/{provider}/toggle\" hx-post=\"/admin/notifications/channels/{provider}/toggle\" hx-swap=\"outerHTML\" hx-disable=\"find button\"><input type=\"hidden\" name=\"generation\" value=\"{next_gen}\"><input type=\"hidden\" name=\"enabled\" value=\"{next_enabled_val}\"><button type=\"submit\" class=\"{btn_class}\">{btn_text}</button></form>"
        );
        let state_badge = if enable {
            "<strong class=\"text-emerald-700\">Канал активен / обновлён</strong>"
        } else {
            "<strong class=\"text-amber-700\">Отключён администратором</strong>"
        };
        let html = format!(
            "<hx-partial hx-target=\"#notify-status-banner\" hx-swap=\"innerHTML\"><div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-2.5 text-sm font-medium text-emerald-900\" role=\"status\">{msg}</div></hx-partial><hx-partial hx-target=\"#channel-state-{provider}\" hx-swap=\"innerHTML\">{state_badge}</hx-partial>{form_html}"
        );
        let mut resp = axum::response::Html(html).into_response();
        let trig = json!({ "miro:toast": { "message": msg, "tone": "success" } }).to_string();
        if let Ok(val) = HeaderValue::from_str(&trig) {
            resp.headers_mut().insert(
                axum::http::header::HeaderName::from_static("hx-trigger"),
                val,
            );
        }
        return Ok(resp);
    }
    Ok(Redirect::to(&format!("/admin/notifications?notice={notice}")).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AdminEmailBridgeForm {
    notify_enabled: Option<String>,
    reply_enabled: Option<String>,
    reply_address: String,
    require_from_match: Option<String>,
}

pub async fn admin_configure_email_bridge(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminEmailBridgeForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }

    let raw_addr = form.reply_address.trim();
    let reply_address = if raw_addr.is_empty() {
        String::new()
    } else {
        mail::email_address(raw_addr)
            .ok_or_else(|| bad("Укажите корректный email-адрес для входящих ответов (например, reply@miropencart.ru)."))?
    };

    sqlx::query(
        "INSERT INTO dm_email_bridge_settings
            (singleton, notify_enabled, reply_enabled, reply_address, require_from_match, updated_at)
         VALUES (true, $1, $2, $3, $4, now())
         ON CONFLICT (singleton) DO UPDATE SET
            notify_enabled = EXCLUDED.notify_enabled,
            reply_enabled = EXCLUDED.reply_enabled,
            reply_address = EXCLUDED.reply_address,
            require_from_match = EXCLUDED.require_from_match,
            updated_at = now()",
    )
    .bind(form.notify_enabled.is_some())
    .bind(form.reply_enabled.is_some())
    .bind(reply_address)
    .bind(form.require_from_match.is_some())
    .execute(&state.db)
    .await?;

    if headers.contains_key("hx-request") {
        let msg = "Настройки почтового моста сохранены.";
        let html = format!(
            "<hx-partial hx-target=\"#notify-status-banner\" hx-swap=\"innerHTML\"><div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-2.5 text-sm font-medium text-emerald-900\" role=\"status\">{msg}</div></hx-partial>"
        );
        let mut resp = axum::response::Html(html).into_response();
        let trig = json!({ "miro:toast": { "message": msg, "tone": "success" } }).to_string();
        if let Ok(val) = HeaderValue::from_str(&trig) {
            resp.headers_mut().insert(
                axum::http::header::HeaderName::from_static("hx-trigger"),
                val,
            );
        }
        return Ok(resp);
    }
    Ok(Redirect::to("/admin/notifications?notice=email_bridge_saved").into_response())
}

#[derive(Deserialize)]
pub struct AdminConfigureForm {
    generation: Uuid,
    token: Option<String>,
}

pub async fn admin_configure(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminConfigureForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    check_provider(&provider)?;
    if actor.user_id != super::admin_access::OWNER || !actor.fresh {
        return Err(AppError::Forbidden);
    }

    configure(&state, &provider, form).await?;
    Ok(Redirect::to("/admin/notifications?notice=saved"))
}

async fn inspect_bot(
    http: &reqwest::Client,
    provider: &str,
    token: &str,
    url: &str,
) -> Result<(String, bool), AppError> {
    let get = |telegram: &str, max: &str| {
        if provider == "telegram" {
            http.get(format!("{TG_API}/bot{token}/{telegram}"))
        } else {
            http.get(format!("{MAX_API}/{max}"))
                .header("Authorization", token)
        }
    };
    async fn read(r: reqwest::RequestBuilder) -> Result<Value, AppError> {
        r.send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| bad("Не удалось проверить бота. Проверьте токен и доступность API."))?
            .json()
            .await
            .map_err(|_| bad("Не удалось прочитать данные бота."))
    }
    let me = read(get("getMe", "me")).await?;
    let profile = if provider == "telegram" {
        &me["result"]
    } else {
        &me
    };
    let name = profile["username"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('@');
    if name.is_empty()
        || name.len() > 80
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return Err(bad("У бота нет публичного имени для подключения."));
    }
    let hooks = read(get("getWebhookInfo", "subscriptions")).await?;
    let found = if provider == "telegram" {
        let target = hooks["result"]["url"]
            .as_str()
            .ok_or_else(|| bad("Не удалось проверить вебхук."))?;
        if !target.is_empty() && target != url {
            return Err(bad("Бот уже подключён к другому сайту."));
        }
        target == url
    } else {
        hooks["subscriptions"]
            .as_array()
            .ok_or_else(|| bad("Не удалось проверить подписки MAX."))?
            .iter()
            .any(|v| v["url"] == url && v["update_types"].as_array().is_none_or(|types| types.is_empty() || ["message_callback","message_created"].iter().all(|kind|types.iter().any(|t|t==*kind))))
    };
    Ok((name.into(), found))
}

// Check previously configured bots without rotating secrets or changing subscriptions.
pub async fn check_existing(state: AppState) {
    for provider in ["max", "telegram"] {
        if let Err(_err) = verify_existing(&state, provider).await {
            tracing::warn!(provider, "Messenger verification unavailable");
        }
    }
}

async fn verify_existing(state: &AppState, provider: &str) -> Result<(), AppError> {
    let Some((cipher,generation))=sqlx::query_as::<_,(Vec<u8>,Uuid)>("SELECT token_cipher,generation FROM author_notify_channels WHERE provider=$1 AND token_cipher IS NOT NULL AND enabled AND webhook_hash<>''")
    .bind(provider).fetch_optional(&state.db).await? else{return Ok(())};
    let token = open_token(provider, &cipher)?;
    let http = build_http_client(state, provider).await?;
    let url = state
        .config
        .primary_origin
        .join(&format!("/webhooks/author-notify/{provider}"))
        .map_err(anyhow::Error::from)?;
    if let (name, true) = inspect_bot(&http, provider, &token, url.as_str()).await? {
        sqlx::query("UPDATE author_notify_channels SET bot_username=$3,verified_at=now(),last_error=NULL WHERE provider=$1 AND generation=$2").bind(provider).bind(generation).bind(name).execute(&state.db).await?;
    } else {
        sqlx::query("UPDATE author_notify_channels SET verified_at=NULL,last_error='Подписка отсутствует. Подключите бота повторно.' WHERE provider=$1 AND generation=$2").bind(provider).bind(generation).execute(&state.db).await?;
    }
    Ok(())
}

async fn configure(
    state: &AppState,
    provider: &str,
    form: AdminConfigureForm,
) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    let old_cipher: Option<Vec<u8>>=sqlx::query_scalar("SELECT token_cipher FROM author_notify_channels WHERE provider=$1 AND generation=$2 FOR UPDATE")
    .bind(provider).bind(form.generation).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    let raw_token = form.token.as_deref().unwrap_or("").trim();
    let sealed = if raw_token.is_empty() {
        old_cipher
    } else {
        if !(15..=512).contains(&raw_token.len())
            || !raw_token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
        {
            return Err(bad("Проверьте формат токена бота."));
        }
        Some(seal_token(provider, raw_token)?)
    };

    let next_gen = Uuid::now_v7();
    let webhook_secret = issue_token()?;

    if state.config.primary_origin.scheme() != "https" {
        return Err(bad("Для регистрации вебхука требуется HTTPS-адрес сайта."));
    }
    let token = open_token(
        provider,
        sealed
            .as_deref()
            .ok_or_else(|| bad("Введите токен бота перед подключением вебхука."))?,
    )?;
    let http = build_http_client(state, provider).await?;
    let webhook_url = state
        .config
        .primary_origin
        .join(&format!("/webhooks/author-notify/{provider}"))
        .map_err(anyhow::Error::from)?;

    let (bot_username, exists) = inspect_bot(&http, provider, &token, webhook_url.as_str()).await?;
    if !exists || !raw_token.is_empty() {
        let result: Value = if provider == "telegram" {
            http.post(format!("{TG_API}/bot{token}/setWebhook"))
                .json(&json!({
                    "url": webhook_url.as_str(),
                    "secret_token": webhook_secret,
                    "allowed_updates": ["message"]
                }))
        } else {
            http.post(format!("{MAX_API}/subscriptions"))
                .header("Authorization", &token)
                .json(&json!({
                    "url": webhook_url.as_str(),
                    "secret": webhook_secret,
                    "update_types": ["message_created", "bot_started", "message_callback"]
                }))
        }
        .send()
        .await
        .map_err(|_| bad("Не удалось связаться с API мессенджера."))?
        .json()
        .await
        .map_err(|_| bad("Мессенджер вернул некорректный ответ при регистрации вебхука."))?;

        let ok = if provider == "telegram" {
            result["ok"] == true
        } else {
            result["success"] == true
        };
        if !ok {
            return Err(bad("Мессенджер отклонил регистрацию вебхука."));
        }
        if !inspect_bot(&http, provider, &token, webhook_url.as_str())
            .await?
            .1
        {
            return Err(bad("Подписка не подтверждена. Повторите подключение."));
        }
    } else {
        sqlx::query("UPDATE author_notify_channels SET bot_username=$2,verified_at=now(),last_error=NULL WHERE provider=$1").bind(provider).bind(bot_username).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    let changed = sqlx::query(
        "UPDATE author_notify_channels
         SET verified_at=now(), bot_username = $2,
             token_cipher = $3,
             webhook_hash = $4,
             generation = $5,
             last_error = NULL,
             updated_at = now()
         WHERE provider = $1 AND generation = $6",
    )
    .bind(provider)
    .bind(&bot_username)
    .bind(&sealed)
    .bind(sha256(webhook_secret.as_bytes()))
    .bind(next_gen)
    .bind(form.generation)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    if changed != 1 {
        return Err(AppError::EditConflict);
    }

    tx.commit().await?;
    Ok(())
}

pub async fn admin_retry(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let rows = sqlx::query(
        "UPDATE author_notify_outbox o
         SET state = 'queued', attempts = 0, run_at = now(), last_error = NULL
         FROM author_notify_channels c
         WHERE o.id = $1
           AND c.provider = o.provider
           AND c.enabled = true
           AND c.token_cipher IS NOT NULL
           AND o.state IN ('failed', 'skipped')",
    )
    .bind(id)
    .execute(&state.db)
    .await?
    .rows_affected();

    if rows != 1 {
        return Err(bad(
            "Повторная отправка невозможна: канал отключён или запись уже отправлена.",
        ));
    }
    if headers.contains_key("hx-request") {
        let html = "<hx-partial hx-target=\"#notify-status-banner\" hx-swap=\"innerHTML\"><div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-2.5 text-sm font-medium text-emerald-900\" role=\"status\">Повторная отправка поставлена в очередь.</div></hx-partial><span class=\"rounded-full bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-800\">queued</span>";
        let mut resp = axum::response::Html(html).into_response();
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("hx-trigger"),
            HeaderValue::from_static(r#"{"miro:toast":{"message":"Повторная отправка поставлена в очередь","tone":"success"}}"#),
        );
        return Ok(resp);
    }
    Ok(Redirect::to("/admin/notifications?notice=retried").into_response())
}

// ============================================================================
// AUTHOR CABINET ROUTES (/seller/notifications)
// ============================================================================

async fn render_seller_page(
    state: &AppState,
    lang: String,
    seller_id: Uuid,
    notice: String,
    pending_link: Option<(String, String, Uuid)>,
) -> Result<Response, AppError> {
    sqlx::query(
        "INSERT INTO author_notification_prefs (seller_id) VALUES ($1) ON CONFLICT (seller_id) DO NOTHING",
    )
    .bind(seller_id)
    .execute(&state.db)
    .await?;

    #[derive(sqlx::FromRow)]
    struct SellerPrefsRow {
        telegram_enabled: bool,
        max_enabled: bool,
        telegram_chat_id: Option<i64>,
        telegram_handle: String,
        telegram_linked_at: Option<String>,
        max_chat_id: Option<i64>,
        max_handle: String,
        max_linked_at: Option<String>,
        notify_sales: bool,
        notify_dm: bool,
        notify_reviews: bool,
        notify_forum: bool,
        notify_payouts: bool,
        notify_moderation: bool,
        quiet_hours_enabled: bool,
        quiet_start_hour: i16,
        quiet_end_hour: i16,
        notify_dm_email: bool,
        allow_tg_max_reply: bool,
    }
    let prefs_fut = async {
        sqlx::query_as::<_, SellerPrefsRow>(
            "SELECT
                telegram_enabled,
                max_enabled,
                telegram_chat_id,
                telegram_handle,
                to_char(telegram_linked_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS telegram_linked_at,
                max_chat_id,
                max_handle,
                to_char(max_linked_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS max_linked_at,
                notify_sales,
                notify_dm,
                notify_reviews,
                notify_forum,
                notify_payouts,
                notify_moderation,
                quiet_hours_enabled,
                quiet_start_hour,
                quiet_end_hour,
                notify_dm_email,
                allow_tg_max_reply
             FROM author_notification_prefs
             WHERE seller_id = $1",
        )
        .bind(seller_id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let chan_fut = async {
        sqlx::query_as::<_, (String, bool, String, bool)>(
            "SELECT provider, enabled, bot_username, (token_cipher IS NOT NULL AND verified_at IS NOT NULL)
             FROM author_notify_channels
             ORDER BY CASE WHEN provider = 'telegram' THEN 0 ELSE 1 END",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let bridge_fut = async {
        Ok::<(bool, bool), AppError>(
            sqlx::query_as(
                "SELECT notify_enabled, reply_enabled FROM dm_email_bridge_settings WHERE singleton = true",
            )
            .fetch_optional(&state.db)
            .await?
            .unwrap_or((true, true)),
        )
    };
    let (prefs, chan_rows, (email_bridge_enabled, email_reply_enabled)) =
        tokio::try_join!(prefs_fut, chan_fut, bridge_fut)?;

    let mut channels = Vec::with_capacity(2);
    let mut pending_link_provider = String::new();
    let mut pending_link_url = String::new();
    let mut pending_link_code = String::new();

    for (provider, admin_enabled, bot_username, bot_ready) in chan_rows {
        if !admin_enabled || !bot_ready {
            continue;
        }
        let is_tg = provider == "telegram";
        let linked = if is_tg {
            prefs.telegram_chat_id.is_some()
        } else {
            prefs.max_chat_id.is_some()
        };
        if let Some((ref p_prov, ref p_code, _)) = pending_link
            && p_prov == &provider
            && admin_enabled
            && bot_ready
        {
            pending_link_provider = provider.clone();
            pending_link_code = p_code.clone();
            pending_link_url = if is_tg {
                format!("https://t.me/{}?start={}", bot_username, p_code)
            } else {
                format!("https://max.ru/{}?start={}", bot_username, p_code)
            };
        }
        channels.push(SellerNotifyChannelCard {
            label: provider_label(&provider).to_owned(),
            provider,
            admin_enabled,
            bot_ready,
            bot_username,
            author_enabled: if is_tg {
                prefs.telegram_enabled
            } else {
                prefs.max_enabled
            },
            linked,
            handle: if is_tg {
                prefs.telegram_handle.clone()
            } else {
                prefs.max_handle.clone()
            },
            linked_at: if is_tg {
                prefs.telegram_linked_at.clone().unwrap_or_default()
            } else {
                prefs.max_linked_at.clone().unwrap_or_default()
            },
        });
    }

    let recent_rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT
            provider,
            event_kind,
            title,
            state,
            to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI')
         FROM author_notify_outbox
         WHERE seller_id = $1
         ORDER BY created_at DESC
         LIMIT 15",
    )
    .bind(seller_id)
    .fetch_all(&state.db)
    .await?;

    let recent = recent_rows
        .into_iter()
        .map(
            |(provider, event_kind, title, state, created_at)| SellerNotifyHistoryRow {
                provider,
                event_kind,
                title,
                state,
                created_at,
            },
        )
        .collect();

    Ok(private_page(HtmlTemplate(SellerNotificationsTemplate {
        lang,
        channels,
        telegram_enabled: prefs.telegram_enabled,
        max_enabled: prefs.max_enabled,
        notify_dm_email: prefs.notify_dm_email,
        allow_tg_max_reply: prefs.allow_tg_max_reply,
        email_bridge_enabled,
        email_reply_enabled,
        notify_sales: prefs.notify_sales,
        notify_dm: prefs.notify_dm,
        notify_reviews: prefs.notify_reviews,
        notify_forum: prefs.notify_forum,
        notify_payouts: prefs.notify_payouts,
        notify_moderation: prefs.notify_moderation,
        quiet_hours_enabled: prefs.quiet_hours_enabled,
        quiet_start_hour: prefs.quiet_start_hour,
        quiet_end_hour: prefs.quiet_end_hour,
        pending_link_id: pending_link
            .map(|(_, _, id)| id.to_string())
            .unwrap_or_default(),
        pending_link_provider,
        pending_link_url,
        pending_link_code,
        notice,
        recent,
    })))
}

async fn notification_user(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    if let Some(admin) = super::auth::admin_session(state, headers).await? {
        return Ok(admin.user_id);
    }
    super::media::seller_id(state, headers).await
}

pub async fn seller_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<NoticeQuery>,
) -> Result<Response, AppError> {
    let seller_id = notification_user(&state, &headers).await?;
    render_seller_page(&state, lang, seller_id, q.notice, None).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SellerPrefsForm {
    telegram_present: Option<String>,
    max_present: Option<String>,
    telegram_enabled: Option<String>,
    max_enabled: Option<String>,
    notify_dm_email: Option<String>,
    allow_tg_max_reply: Option<String>,
    notify_sales: Option<String>,
    notify_dm: Option<String>,
    notify_reviews: Option<String>,
    notify_forum: Option<String>,
    notify_payouts: Option<String>,
    notify_moderation: Option<String>,
    quiet_hours_enabled: Option<String>,
    quiet_start_hour: Option<i16>,
    quiet_end_hour: Option<i16>,
}

pub async fn seller_save_prefs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SellerPrefsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let seller_id = notification_user(&state, &headers).await?;
    let start_h = form.quiet_start_hour.unwrap_or(23).clamp(0, 23);
    let end_h = form.quiet_end_hour.unwrap_or(8).clamp(0, 23);

    sqlx::query(
        "INSERT INTO author_notification_prefs (
            seller_id, telegram_enabled, max_enabled, notify_dm_email, allow_tg_max_reply,
            notify_sales, notify_dm, notify_reviews, notify_forum, notify_payouts, notify_moderation,
            quiet_hours_enabled, quiet_start_hour, quiet_end_hour, updated_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, now())
         ON CONFLICT (seller_id) DO UPDATE SET
            telegram_enabled = CASE WHEN $15 AND EXISTS(SELECT FROM author_notify_channels WHERE provider='telegram' AND enabled AND verified_at IS NOT NULL) THEN EXCLUDED.telegram_enabled ELSE author_notification_prefs.telegram_enabled END,
            max_enabled = CASE WHEN $16 AND EXISTS(SELECT FROM author_notify_channels WHERE provider='max' AND enabled AND verified_at IS NOT NULL) THEN EXCLUDED.max_enabled ELSE author_notification_prefs.max_enabled END,
            notify_dm_email = EXCLUDED.notify_dm_email,
            allow_tg_max_reply = EXCLUDED.allow_tg_max_reply,
            notify_sales = EXCLUDED.notify_sales,
            notify_dm = EXCLUDED.notify_dm,
            notify_reviews = EXCLUDED.notify_reviews,
            notify_forum = EXCLUDED.notify_forum,
            notify_payouts = EXCLUDED.notify_payouts,
            notify_moderation = EXCLUDED.notify_moderation,
            quiet_hours_enabled = EXCLUDED.quiet_hours_enabled,
            quiet_start_hour = EXCLUDED.quiet_start_hour,
            quiet_end_hour = EXCLUDED.quiet_end_hour,
            updated_at = now()",
    )
    .bind(seller_id)
    .bind(form.telegram_enabled.is_some())
    .bind(form.max_enabled.is_some())
    .bind(form.notify_dm_email.is_some())
    .bind(form.allow_tg_max_reply.is_some())
    .bind(form.notify_sales.is_some())
    .bind(form.notify_dm.is_some())
    .bind(form.notify_reviews.is_some())
    .bind(form.notify_forum.is_some())
    .bind(form.notify_payouts.is_some())
    .bind(form.notify_moderation.is_some())
    .bind(form.quiet_hours_enabled.is_some())
    .bind(start_h)
    .bind(end_h)
    .bind(form.telegram_present.is_some() || form.telegram_enabled.is_some())
    .bind(form.max_present.is_some() || form.max_enabled.is_some())
    .execute(&state.db)
    .await?;

    if headers.contains_key("hx-request") {
        let html = "<div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-4 py-2.5 text-sm font-medium text-emerald-900\" role=\"status\">Настройки уведомлений сохранены.</div>";
        let mut resp = axum::response::Html(html).into_response();
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("hx-trigger"),
            HeaderValue::from_static(
                r#"{"miro:toast":{"message":"Настройки уведомлений сохранены","tone":"success"}}"#,
            ),
        );
        return Ok(resp);
    }
    Ok(Redirect::to("/seller/notifications?notice=prefs_saved").into_response())
}

/// Renders the one-time deep-link code directly in the POST response body (no-store + same-origin),
/// keeping the secret out of browser URL history and server access logs.
pub async fn seller_start_link(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    check_provider(&provider)?;
    let seller_id = notification_user(&state, &headers).await?;

    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled AND token_cipher IS NOT NULL AND verified_at IS NOT NULL FROM author_notify_channels WHERE provider = $1",
    )
    .bind(&provider)
    .fetch_optional(&state.db)
    .await?
    .unwrap_or(false);

    if !enabled {
        return Ok(Redirect::to("/seller/notifications?notice=channel_disabled").into_response());
    }

    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("notify:{provider}:{seller_id}"))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM author_notify_link_codes WHERE seller_id=$1 AND provider=$2 AND consumed_at IS NULL").bind(seller_id).bind(&provider).execute(&mut *tx).await?;
    let raw_code = issue_token()?;
    let code_hash = sha256(raw_code.as_bytes());
    let attempt: Uuid = sqlx::query_scalar(
        "INSERT INTO author_notify_link_codes (seller_id, provider, code_hash, expires_at)
         VALUES ($1, $2, $3, now() + interval '15 minutes') RETURNING id",
    )
    .bind(seller_id)
    .bind(&provider)
    .bind(&code_hash)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    render_seller_page(
        &state,
        lang,
        seller_id,
        String::new(),
        Some((provider, raw_code, attempt)),
    )
    .await
}

// A wake-up is only a hint. Authorize and read committed state on each check.
// No database connection is held while a browser waits.
static LINK_EVENTS: std::sync::LazyLock<tokio::sync::broadcast::Sender<Uuid>> =
    std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(128).0);

pub async fn link_status(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(attempt): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let mut events = LINK_EVENTS.subscribe();
    let user = notification_user(&state, &headers).await?;
    for pass in 0..2 {
        let status=sqlx::query_scalar::<_,i64>(
            "SELECT CASE WHEN l.consumed_at IS NOT NULL THEN
              CASE WHEN l.consumed_at = CASE WHEN l.provider='max' THEN p.max_linked_at ELSE p.telegram_linked_at END
                THEN -1 ELSE 0 END
              ELSE ceil(extract(epoch FROM l.expires_at-now()))::bigint END
             FROM author_notify_link_codes l
             JOIN author_notify_channels c ON c.provider=l.provider AND c.enabled AND c.verified_at IS NOT NULL
             LEFT JOIN author_notification_prefs p ON p.seller_id=l.seller_id
             WHERE l.id=$1 AND l.seller_id=$2 AND (l.consumed_at IS NOT NULL OR l.expires_at>now())")
            .bind(attempt).bind(user).fetch_optional(&state.db).await?;
        match status {
            Some(-1) => return render_seller_page(&state, lang, user, String::new(), None).await,
            Some(seconds) if seconds > 0 => {
                if pass == 1 {
                    break;
                }
                let wait = std::time::Duration::from_secs(seconds.min(20) as u64);
                let _ = tokio::time::timeout(wait, async {
                    while let Ok(changed) = events.recv().await {
                        if changed == user {
                            break;
                        }
                    }
                })
                .await;
                if notification_user(&state, &headers).await? != user {
                    return Err(AppError::Forbidden);
                }
            }
            _ => return Ok(private_page(StatusCode::GONE)),
        }
    }
    Ok(private_page(StatusCode::NO_CONTENT))
}

pub async fn seller_unlink(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    check_provider(&provider)?;
    let seller_id = notification_user(&state, &headers).await?;

    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("notify:{provider}:{seller_id}"))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM author_notify_link_codes WHERE seller_id=$1 AND provider=$2 AND consumed_at IS NULL").bind(seller_id).bind(&provider).execute(&mut *tx).await?;
    if provider == "telegram" {
        sqlx::query(
            "UPDATE author_notification_prefs
             SET telegram_chat_id = NULL, telegram_handle = '', telegram_linked_at = NULL, updated_at = now()
             WHERE seller_id = $1",
        )
        .bind(seller_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE author_notification_prefs
             SET max_chat_id = NULL, max_user_id = NULL, max_handle = '', max_linked_at = NULL, updated_at = now()
             WHERE seller_id = $1",
        )
        .bind(seller_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(Redirect::to("/seller/notifications?notice=unlinked"))
}

pub async fn seller_test(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    check_provider(&provider)?;
    let seller_id = notification_user(&state, &headers).await?;
    let queued = author_notifications::enqueue_test_ping(&state.db, seller_id, &provider).await?;
    let notice = if queued {
        "test_queued"
    } else {
        "channel_disabled"
    };
    if headers.contains_key("hx-request") {
        let msg = if queued {
            format!(
                "Тестовое уведомление отправлено в {}.",
                provider_label(&provider)
            )
        } else {
            format!(
                "Канал {} отключён или не привязан.",
                provider_label(&provider)
            )
        };
        let cls = if queued {
            "border-emerald-200 bg-emerald-50 text-emerald-900"
        } else {
            "border-amber-200 bg-amber-50 text-amber-900"
        };
        let html = format!(
            "<div class=\"rounded-xl border {cls} px-4 py-2.5 text-sm font-medium\" role=\"status\">{msg}</div>"
        );
        let mut resp = axum::response::Html(html).into_response();
        let tone = if queued { "success" } else { "warn" };
        let trig = json!({ "miro:toast": { "message": msg, "tone": tone } }).to_string();
        if let Ok(val) = HeaderValue::from_str(&trig) {
            resp.headers_mut().insert(
                axum::http::header::HeaderName::from_static("hx-trigger"),
                val,
            );
        }
        return Ok(resp);
    }
    Ok(Redirect::to(&format!("/seller/notifications?notice={notice}")).into_response())
}

// ============================================================================
// WEBHOOK FOR DEEP-LINK BINDING + TWO-WAY DM REPLIES (/webhooks/author-notify/{provider})
// ============================================================================

fn extract_private_start(
    provider: &str,
    body: &Value,
) -> Option<(i64, Option<i64>, String, String)> {
    if provider == "telegram" {
        let msg = &body["message"];
        if msg["from"]["is_bot"] == true || msg["chat"]["type"].as_str() != Some("private") {
            return None;
        }
        let chat_id = msg["chat"]["id"].as_i64()?;
        let user_id = msg["from"]["id"].as_i64();
        let text = msg["text"].as_str()?.trim();
        let code = text.strip_prefix("/start ")?.trim();
        if code.is_empty() {
            return None;
        }
        let handle = msg["from"]["username"]
            .as_str()
            .map(|u| format!("@{u}"))
            .or_else(|| msg["from"]["first_name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("id:{chat_id}"));
        Some((chat_id, user_id, handle, code.to_owned()))
    } else {
        if body["update_type"] == "bot_started" {
            let chat_id = body["chat_id"].as_i64()?;
            let user_id = body["user"]["user_id"].as_i64();
            let code = body["payload"].as_str()?.trim();
            if code.is_empty() {
                return None;
            }
            let handle = body["user"]["username"]
                .as_str()
                .map(|u| format!("@{u}"))
                .or_else(|| body["user"]["name"].as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("max:{chat_id}"));
            return Some((chat_id, user_id, handle, code.to_owned()));
        }
        if body["update_type"] == "message_created" {
            let msg = &body["message"];
            if msg["sender"]["is_bot"] == true
                || msg["recipient"]["chat_type"].as_str() != Some("dialog")
            {
                return None;
            }
            let chat_id = msg["recipient"]["chat_id"].as_i64()?;
            let user_id = msg["sender"]["user_id"].as_i64();
            let text = msg["body"]["text"].as_str()?.trim();
            let code = text.strip_prefix("/start ")?.trim();
            if code.is_empty() {
                return None;
            }
            let handle = msg["sender"]["username"]
                .as_str()
                .map(|u| format!("@{u}"))
                .or_else(|| msg["sender"]["name"].as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("max:{chat_id}"));
            return Some((chat_id, user_id, handle, code.to_owned()));
        }
        None
    }
}

/// Extracts an author's native Swipe/Reply to a DM notification in Telegram or MAX.
/// Returns `(chat_id, external_event_id, reply_to_external_mid, text)`.
fn extract_private_reply(provider: &str, body: &Value) -> Option<(i64, String, String, String)> {
    if provider == "telegram" {
        let msg = &body["message"];
        if msg["from"]["is_bot"] == true || msg["chat"]["type"].as_str() != Some("private") {
            return None;
        }
        let chat_id = msg["chat"]["id"].as_i64()?;
        let msg_id = msg["message_id"].as_i64()?;
        let reply_to_id = msg["reply_to_message"]["message_id"].as_i64()?;
        let text = msg["text"].as_str()?.trim();
        if text.is_empty() || text.starts_with('/') {
            return None;
        }
        Some((
            chat_id,
            format!("tg:{chat_id}:{msg_id}"),
            reply_to_id.to_string(),
            text.to_owned(),
        ))
    } else {
        if body["update_type"] != "message_created" {
            return None;
        }
        let msg = &body["message"];
        if msg["sender"]["is_bot"] == true
            || msg["recipient"]["chat_type"].as_str() != Some("dialog")
        {
            return None;
        }
        let chat_id = msg["recipient"]["chat_id"].as_i64()?;
        let mid = msg["body"]["mid"].as_str()?.trim();
        let link = &msg["link"];
        if link["type"].as_str() != Some("reply") {
            return None;
        }
        let reply_to_mid = link["mid"]
            .as_str()
            .or_else(|| link["message"]["mid"].as_str())?
            .trim();
        if reply_to_mid.is_empty() {
            return None;
        }
        let text = msg["body"]["text"].as_str()?.trim();
        if text.is_empty() || text.starts_with('/') {
            return None;
        }
        Some((
            chat_id,
            format!("max:{chat_id}:{mid}"),
            reply_to_mid.to_owned(),
            text.to_owned(),
        ))
    }
}

fn extract_private_plain_message(provider: &str, body: &Value) -> Option<i64> {
    if provider == "telegram" {
        let msg = &body["message"];
        if msg["from"]["is_bot"] == true || msg["chat"]["type"].as_str() != Some("private") {
            return None;
        }
        let text = msg["text"].as_str()?.trim();
        if text.starts_with("/start") {
            return None;
        }
        msg["chat"]["id"].as_i64()
    } else {
        if body["update_type"] != "message_created" {
            return None;
        }
        let msg = &body["message"];
        if msg["sender"]["is_bot"] == true
            || msg["recipient"]["chat_type"].as_str() != Some("dialog")
        {
            return None;
        }
        let text = msg["body"]["text"].as_str()?.trim();
        if text.starts_with("/start") {
            return None;
        }
        msg["recipient"]["chat_id"].as_i64()
    }
}

pub async fn webhook_receive(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<StatusCode, AppError> {
    check_provider(&provider)?;
    let row: Option<(String, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT webhook_hash, token_cipher
         FROM author_notify_channels
         WHERE provider = $1 AND enabled = true",
    )
    .bind(&provider)
    .fetch_optional(&state.db)
    .await?;

    let Some((digest, sealed_token)) = row else {
        return Err(AppError::NotFound);
    };

    let secret_header = if provider == "telegram" {
        "x-telegram-bot-api-secret-token"
    } else {
        "x-max-bot-api-secret"
    };
    let supplied = headers
        .get(secret_header)
        .ok_or(AppError::Forbidden)?
        .as_bytes();
    if digest.is_empty() || !bool::from(sha256(supplied).as_bytes().ct_eq(digest.as_bytes())) {
        return Err(AppError::Forbidden);
    }

    let token_opt = sealed_token
        .as_deref()
        .and_then(|c| open_token(&provider, c).ok());

    // 1. Interactive inline button clicks (MAX `message_callback` & Telegram `callback_query`)
    if let Some(cb) = crate::services::messenger_buttons::extract_callback(&provider, &body) {
        if provider=="max" && cb.payload.starts_with("letter:") {
            if let Some(token)=token_opt.as_deref() {
                crate::services::newsroom::mail_max::callback(&state,token,&cb,&body).await;
            }
            return Ok(StatusCode::OK)
        }
        if let Some(ref token) = token_opt {
            let _ =
                crate::services::messenger_buttons::handle_callback(&state, &provider, token, &cb)
                    .await;
        }
        return Ok(StatusCode::OK);
    }

    if provider == "max" && let Some(token) = token_opt.as_deref() {
        match crate::services::newsroom::mail_max::actions::instruction(&state, &body).await {
            Ok(Some((chat, feedback))) => {
                if !feedback.is_empty() {
                    let _ = send_direct_message(&state, &provider, token, chat, feedback).await;
                }
                return Ok(StatusCode::OK);
            }
            Err(_) => return Ok(StatusCode::SERVICE_UNAVAILABLE),
            Ok(None) => {}
        }
    }

    if let Some((chat_id, user_id, handle, code)) = extract_private_start(&provider, &body)
        && let Ok(Some(linked_user)) =
            consume_link_code(&state.db, &provider, &code, chat_id, user_id, &handle).await
    {
        let _ = LINK_EVENTS.send(linked_user);
        if let Some(ref token) = token_opt {
            let label = provider_label(&provider);
            let _ = send_direct_message(
                &state,
                &provider,
                token,
                chat_id,
                &format!("Готово! Ваш {label} успешно привязан к кабинету автора Мир OpenCart.\n\nКогда покупатель напишет вам в ЛС, просто сделайте «Ответить» (Reply) на уведомление бота — ответ сразу уйдёт клиенту на сайт."),
            )
            .await;
        }
        return Ok(StatusCode::OK);
    }

    if let Some((chat_id, event_id, reply_mid, text)) = extract_private_reply(&provider, &body) {
        // Check if this reply belongs to an active interactive session (e.g. MAX AI editorial edit prompt)
        if let Ok(Some(session_feedback)) =
            crate::services::messenger_buttons::try_handle_reply_session(
                &state, &provider, chat_id, &text,
            )
            .await
        {
            if let Some(ref token) = token_opt {
                let _ =
                    send_direct_message(&state, &provider, token, chat_id, &session_feedback).await;
            }
            return Ok(StatusCode::OK);
        }

        let feedback = match dm_bridge::process_messenger_dm_reply(
            &state,
            &provider,
            chat_id,
            &event_id,
            &reply_mid,
            &text,
        )
        .await
        {
            Ok(Some((_thread_id, module_title))) => Some(format!(
                "✓ Ответ доставлен покупателю в переписку по модулю «{module_title}» (и продублирован на почту покупателя, если она подтверждена)."
            )),
            Ok(None) => Some(
                "Не удалось привязать ответ к диалогу: используйте «Ответить» (Reply) на уведомление о личном сообщении (срок 30 дней) или ответьте в кабинете."
                    .to_owned(),
            ),
            Err(_) => None,
        };
        if let (Some(msg), Some(token)) = (feedback, token_opt.as_ref()) {
            let _ = send_direct_message(&state, &provider, token, chat_id, &msg).await;
        }
        return Ok(StatusCode::OK);
    }

    if let Some(chat_id) = extract_private_plain_message(&provider, &body)
        && let Some(ref token) = token_opt
    {
        let _ = send_direct_message(
            &state,
            &provider,
            token,
            chat_id,
            "Чтобы отправить ответ покупателю прямо на сайт, нажмите «Ответить» (Reply) именно на нужное уведомление о сообщении в ЛС.",
        )
        .await;
    }

    Ok(StatusCode::OK)
}

// ============================================================================
// INBOUND EMAIL REPLY WEBHOOK (/webhooks/inbound-email)
// ============================================================================

#[derive(Deserialize)]
pub struct InboundEmailWebhookBody {
    #[serde(
        default,
        alias = "MessageID",
        alias = "message-id",
        alias = "Message-Id"
    )]
    message_id: Option<String>,
    #[serde(alias = "To", alias = "OriginalRecipient", alias = "Delivered-To")]
    recipient: String,
    #[serde(alias = "From", alias = "from")]
    sender: String,
    #[serde(default, alias = "Subject")]
    subject: Option<String>,
    #[serde(default, alias = "TextBody", alias = "body-plain")]
    text: Option<String>,
    #[serde(default, alias = "StrippedTextReply", alias = "stripped-text")]
    stripped_text: Option<String>,
    #[serde(default, alias = "HtmlBody", alias = "body-html")]
    html: Option<String>,
    #[serde(default)]
    auth_verified: Option<bool>,
}

/// Receives parsed inbound email replies from the mail relay (Haraka / Postmark / Mailgun)
/// and delivers verified buyer or author replies straight into `direct_messages` + live WebSocket.
pub async fn inbound_email_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<InboundEmailWebhookBody>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let expected = std::env::var("DM_INBOUND_WEBHOOK_SECRET").unwrap_or_default();
    if expected.trim().len() < 16 {
        return Err(AppError::NotFound);
    }

    let supplied = headers
        .get("x-miro-inbound-secret")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
        })
        .unwrap_or("");

    let exp_hash = sha256(expected.trim().as_bytes());
    let sup_hash = sha256(supplied.trim().as_bytes());
    if !bool::from(sup_hash.as_bytes().ct_eq(exp_hash.as_bytes())) {
        return Err(AppError::Forbidden);
    }

    let payload = InboundEmailPayload {
        message_id: body.message_id,
        recipient: body.recipient,
        sender: body.sender,
        subject: body.subject,
        text: body.text,
        stripped_text: body.stripped_text,
        html: body.html,
        auth_verified: body.auth_verified,
    };

    let outcome = dm_bridge::ingest_inbound_email_reply(&state, &payload).await?;
    match outcome {
        InboundEmailOutcome::Delivered {
            conversation_id,
            message_id,
        } => Ok((
            StatusCode::OK,
            Json(json!({
                "status": "delivered",
                "conversation_id": conversation_id,
                "message_id": message_id
            })),
        )),
        InboundEmailOutcome::Duplicate => {
            Ok((StatusCode::OK, Json(json!({ "status": "duplicate" }))))
        }
        InboundEmailOutcome::Rejected(reason) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "status": "rejected", "reason": reason })),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_telegram_private_start_and_ignores_groups() {
        let ok = json!({
            "message": {
                "chat": {"id": 99123, "type": "private"},
                "from": {"id": 99123, "is_bot": false, "username": "oc_author"},
                "text": "/start abc1234567890"
            }
        });
        let (chat, _, handle, code) = extract_private_start("telegram", &ok).unwrap();
        assert_eq!(chat, 99123);
        assert_eq!(handle, "@oc_author");
        assert_eq!(code, "abc1234567890");

        let group = json!({
            "message": {
                "chat": {"id": -1001, "type": "supergroup"},
                "from": {"id": 99123, "is_bot": false},
                "text": "/start abc1234567890"
            }
        });
        assert!(extract_private_start("telegram", &group).is_none());
    }

    #[test]
    fn extracts_telegram_and_max_dm_replies() {
        let tg_reply = json!({
            "message": {
                "message_id": 702,
                "chat": {"id": 99123, "type": "private"},
                "from": {"id": 99123, "is_bot": false},
                "reply_to_message": {"message_id": 701},
                "text": "Да, совместим с ocStore 3.0.3.7!"
            }
        });
        let (chat, eid, rmid, text) = extract_private_reply("telegram", &tg_reply).unwrap();
        assert_eq!(chat, 99123);
        assert_eq!(eid, "tg:99123:702");
        assert_eq!(rmid, "701");
        assert_eq!(text, "Да, совместим с ocStore 3.0.3.7!");

        let max_reply = json!({
            "update_type": "message_created",
            "message": {
                "recipient": {"chat_type": "dialog", "chat_id": 554433},
                "sender": {"is_bot": false, "user_id": 7788},
                "link": {"type": "reply", "mid": "mid_orig_99"},
                "body": {"mid": "mid_reply_100", "text": "Обновите модификаторы, пожалуйста."}
            }
        });
        let (mchat, meid, mrmid, mtext) = extract_private_reply("max", &max_reply).unwrap();
        assert_eq!(mchat, 554433);
        assert_eq!(meid, "max:554433:mid_reply_100");
        assert_eq!(mrmid, "mid_orig_99");
        assert_eq!(mtext, "Обновите модификаторы, пожалуйста.");
    }

    #[test]
    fn extracts_max_bot_started_and_dialog_start_only() {
        let started = json!({
            "update_type": "bot_started",
            "chat_id": 554433,
            "payload": "maxcode_987654321",
            "user": {"user_id": 7788, "name": "Иван"}
        });
        let (chat, uid, handle, code) = extract_private_start("max", &started).unwrap();
        assert_eq!(chat, 554433);
        assert_eq!(uid, Some(7788));
        assert_eq!(handle, "Иван");
        assert_eq!(code, "maxcode_987654321");

        let group_chat = json!({
            "update_type": "message_created",
            "message": {
                "recipient": {"chat_type": "chat", "chat_id": 100},
                "sender": {"is_bot": false, "name": "Иван"},
                "body": {"text": "/start maxcode_987654321"}
            }
        });
        assert!(extract_private_start("max", &group_chat).is_none());
    }
}
