use super::{
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        autopublish::{self, AutopublishSettings},
        chat_hub::{AutopublishEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},

    },
    state::AppState,
};
use askama::Template;
use axum::{
    Form,
    extract::{
        Extension, Path, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use bytes::Bytes;
use miropencart_templates::autopublish::{
    AdminAutopublishOutboxPartial, AdminAutopublishTemplate, AutopublishChannelView,
    AutopublishOutboxView, AutopublishRouteView, AutopublishSettingsView,
};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, broadcast};
use uuid::Uuid;

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "telegram" => "Telegram-канал",
        "vk" => "Стена сообщества VK",
        "max" => "MAX канал / чат",
        "dzen_rss" => "Дзен RSS 2.0",
        _ => "Канал",
    }
}

fn source_label(kind: &str) -> &'static str {
    match kind {
        "news" => "Новости сайта",
        "module_new" => "Новые модули",
        "blog" => "Статьи блога",
        "module_release" => "Обновления модулей",
        "forum_digest" => "Дайджест форума",
        "exchange_top" => "Крупные задачи Биржи",
        _ => "Событие",
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "queued" => "В очереди",
        "sending" => "Отправляется",
        "published" => "Опубликовано",
        "unknown" => "Нужна сверка",
        "failed" => "Ошибка",
        "skipped" => "Пропущено",
        "cancelled" => "Отменено",
        _ => "Неизвестно",
    }
}

fn hx_toast(mut resp: Response, message: &str, tone: &str) -> Response {
    let payload = serde_json::json!({
        "miro:toast": {
            "message": message,
            "tone": tone,
        }
    })
    .to_string();
    if let Ok(val) = HeaderValue::from_str(&payload) {
        resp.headers_mut()
            .insert(HeaderName::from_static("hx-trigger"), val);
    }
    resp
}

// ============================================================================
// PUBLIC / CRAWLER FEED: /news/dzen.xml (Moka L1 Cached + ETag)
// ============================================================================

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DzenQuery {
    token: String,
}

pub async fn dzen_feed(
    State(state): State<AppState>,
    Query(q): Query<DzenQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let graph = autopublish::load_graph_cached(&state).await?;
    let settings = &graph.settings;
    if !settings.dzen_feed_enabled {
        return Err(AppError::NotFound);
    }
    if let Some(expected_hash) = settings.dzen_token_hash.as_deref() {
        let candidate = q.token.trim();
        if candidate.is_empty() {
            return Err(AppError::Forbidden);
        }
        let got_hash = ring::digest::digest(&ring::digest::SHA256,candidate.as_bytes());
        if got_hash.as_ref().ct_eq(expected_hash).unwrap_u8() != 1 {
            return Err(AppError::Forbidden);
        }
    }

    let feed = autopublish::render_dzen_rss_cached(&state).await?;
    let count = feed.items_count;

    // Асинхронная фиксация обхода краулера Дзена с троттлингом (не чаще 1 раза в 60 сек)
    if autopublish::should_record_dzen_fetch() {
        let user_agent = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("Дзен-краулер")
            .chars()
            .take(120)
            .collect::<String>();
        let bg_state = state.clone();
        tokio::spawn(async move {
            let fetched_at: Option<String> = sqlx::query_scalar(
                "UPDATE autopublish_settings
                 SET dzen_last_fetched_at = now(), dzen_last_user_agent = $1
                 WHERE singleton = true
                 RETURNING to_char(dzen_last_fetched_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')",
            )
            .bind(&user_agent)
            .fetch_optional(&bg_state.db)
            .await
            .ok()
            .flatten();
            if let Some(ts) = fetched_at {
                bg_state
                    .chat_hub
                    .publish_autopublish(AutopublishEvent::DzenFeedFetched {
                        fetched_at: ts,
                        user_agent,
                        items_count: count,
                    });
            }
        });
    }

    let mut resp = crate::delivery::public_document(
        &headers,
        "application/rss+xml; charset=utf-8",
        feed.xml.clone(),
    );
    if settings.dzen_token_hash.is_some() {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    Ok(resp)
}

// ============================================================================
// ADMIN UI & HTMX 4 PARTIALS: /admin/autopublish
// ============================================================================

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct NoticeQuery {
    notice: String,
}

async fn load_outbox(state: &AppState) -> Result<Vec<AutopublishOutboxView>, AppError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        channel_label: String,
        provider: String,
        source_kind: String,
        status: String,
        attempts: i32,
        external_url: String,
        preview: String,
        last_error: String,
        next_run_at: String,
        published_at: String,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT o.id, c.label AS channel_label, c.provider, o.source_kind, o.status,
                o.attempts, o.external_url, o.last_error,
                coalesce(o.payload_json->>'target','') || ' · ' || left(o.rendered_text,240) AS preview,
                to_char(o.next_run_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS next_run_at,
                coalesce(to_char(o.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'), '') AS published_at
         FROM (
           (SELECT id, channel_id, source_kind, status, attempts, external_url, last_error, payload_json, rendered_text, next_run_at, published_at, created_at FROM autopublish_outbox WHERE status='unknown' ORDER BY created_at DESC,id DESC LIMIT 40)
           UNION ALL
           (SELECT id, channel_id, source_kind, status, attempts, external_url, last_error, payload_json, rendered_text, next_run_at, published_at, created_at FROM autopublish_outbox WHERE status<>'unknown' ORDER BY created_at DESC,id DESC LIMIT 40)
         ) o JOIN autopublish_channels c ON c.id=o.channel_id
         ORDER BY (o.status='unknown') DESC, o.created_at DESC, o.id DESC",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| AutopublishOutboxView {
            id: r.id.to_string(),
            channel_label: r.channel_label,
            provider: r.provider,
            source_kind: r.source_kind,
            status_label: status_label(&r.status),
            status: r.status,
            attempts: r.attempts,
            preview: r.preview,
            external_url: r.external_url,
            last_error: r.last_error,
            next_run_at: r.next_run_at,
            published_at: r.published_at,
        })
        .collect())
}

pub async fn admin_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_actor): Extension<AdminSession>,
    Query(q): Query<NoticeQuery>,
) -> Result<impl IntoResponse, AppError> {
    #[derive(sqlx::FromRow)]
    struct ChRow {
        id: Uuid,
        provider: String,
        label: String,
        target_ref: String,
        has_token: bool,
        template_body: String,
        utm_source: String,
        attach_cover: bool,
        include_link_button: bool,
        button_label: String,
        enabled: bool,
        generation: Uuid,
        last_published_at: String,
        last_error: String,
        sent_count: i64,
        fail_count: i64,
    }
    #[derive(sqlx::FromRow)]
    struct RRow {
        id: Uuid,
        source_kind: String,
        category_slug: String,
        channel_id: Uuid,
        channel_label: String,
        priority: i32,
        auto_publish: bool,
        delay_minutes: i32,
    }

    let settings_fut = autopublish::load_settings(&state);
    let feed_fut = autopublish::render_dzen_rss_cached(&state);
    let ch_fut = async {
        sqlx::query_as::<_, ChRow>(
            "SELECT id, provider, label, target_ref, (token_ciphertext IS NOT NULL) AS has_token,
                    template_body, utm_source, attach_cover, include_link_button, button_label,
                    enabled, generation,
                    coalesce(to_char(last_published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI'), '') AS last_published_at,
                    coalesce(last_error, '') AS last_error,
                    sent_count, fail_count
             FROM autopublish_channels
             ORDER BY CASE provider WHEN 'telegram' THEN 0 WHEN 'max' THEN 1 ELSE 2 END, label",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let routes_fut = async {
        sqlx::query_as::<_, RRow>(
            "SELECT g.id, g.source_kind, g.category_slug, g.channel_id, c.label AS channel_label,
                    g.priority, g.auto_publish, g.delay_minutes
             FROM autopublish_route_graph g
             JOIN autopublish_channels c ON c.id = g.channel_id
             ORDER BY g.source_kind, g.priority ASC, g.id ASC",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let outbox_fut = load_outbox(&state);
    let cats_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT slug, name_ru FROM categories WHERE published ORDER BY sort_order, name_ru",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };

    let (settings, feed, ch_rows, route_rows, outbox, categories): (
        AutopublishSettings,
        _,
        Vec<ChRow>,
        Vec<RRow>,
        Vec<AutopublishOutboxView>,
        Vec<(String, String)>,
    ) = tokio::try_join!(settings_fut, feed_fut, ch_fut, routes_fut, outbox_fut, cats_fut)?;

    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let settings_view = AutopublishSettingsView {
        enabled: settings.enabled,
        quiet_hours_enabled: settings.quiet_hours_enabled,
        quiet_start_hour: settings.quiet_start_hour,
        quiet_end_hour: settings.quiet_end_hour,
        min_interval_minutes: settings.min_interval_minutes,
        default_utm_campaign: settings.default_utm_campaign,
        dzen_feed_enabled: settings.dzen_feed_enabled,
        dzen_feed_title: settings.dzen_feed_title,
        dzen_feed_description: settings.dzen_feed_description,
        dzen_has_token: settings.dzen_token_hash.is_some(),
        dzen_last_fetched_at: settings.dzen_last_fetched_at.unwrap_or_default(),
        dzen_last_user_agent: settings.dzen_last_user_agent,
        dzen_feed_url: format!("{origin}/news/dzen.xml"),
        dzen_items_count: feed.items_count,
    };

    let channels = ch_rows
        .into_iter()
        .map(|c| AutopublishChannelView {
            id: c.id.to_string(),
            provider_label: provider_label(&c.provider),
            provider: c.provider,
            label: c.label,
            target_ref: c.target_ref,
            has_token: c.has_token,
            template_body: c.template_body,
            utm_source: c.utm_source,
            attach_cover: c.attach_cover,
            include_link_button: c.include_link_button,
            button_label: c.button_label,
            enabled: c.enabled,
            generation: c.generation.to_string(),
            last_published_at: c.last_published_at,
            last_error: c.last_error,
            sent_count: c.sent_count,
            fail_count: c.fail_count,
        })
        .collect();

    let routes = route_rows
        .into_iter()
        .map(|r| AutopublishRouteView {
            id: r.id.to_string(),
            source_label: source_label(&r.source_kind),
            source_kind: r.source_kind,
            category_slug: r.category_slug,
            channel_id: r.channel_id.to_string(),
            channel_label: r.channel_label,
            priority: r.priority,
            auto_publish: r.auto_publish,
            delay_minutes: r.delay_minutes,
        })
        .collect();

    Ok(visitor::no_store(HtmlTemplate(AdminAutopublishTemplate {
        lang,
        notice: q.notice,
        settings: settings_view,
        channels,
        routes,
        outbox,
        categories,
    })))
}

pub async fn admin_outbox_partial(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let outbox = load_outbox(&state).await?;
    Ok(visitor::no_store(HtmlTemplate(
        AdminAutopublishOutboxPartial { outbox },
    )))
}

#[derive(Deserialize)]
pub struct SaveSettingsForm {
    enabled: Option<String>,
    quiet_hours_enabled: Option<String>,
    quiet_start_hour: i16,
    quiet_end_hour: i16,
    min_interval_minutes: i32,
    default_utm_campaign: String,
    dzen_feed_enabled: Option<String>,
    dzen_feed_title: String,
    dzen_feed_description: String,
    dzen_token: Option<String>,
    clear_dzen_token: Option<String>,
}

pub async fn save_settings(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<SaveSettingsForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !(0..=23).contains(&form.quiet_start_hour)
        || !(0..=23).contains(&form.quiet_end_hour)
        || !(0..=1440).contains(&form.min_interval_minutes)
        || form.dzen_feed_title.trim().is_empty()
        || form.dzen_feed_title.chars().count() > 140
        || form.dzen_feed_description.chars().count() > 400
    {
        return Err(AppError::BadRequest(
            "Проверьте параметры тихих часов, паузы и заголовка Дзен-ленты.".into(),
        ));
    }

    let mut new_hash: Option<Option<Vec<u8>>> = None;
    if form.clear_dzen_token.is_some() {
        new_hash = Some(None);
    } else if let Some(tok) = form.dzen_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if tok.len() < 12 || tok.len() > 128 {
            return Err(AppError::BadRequest(
                "Секретный токен Дзен-фида должен быть от 12 до 128 символов.".into(),
            ));
        }
        new_hash = Some(Some(ring::digest::digest(&ring::digest::SHA256,tok.as_bytes()).as_ref().to_vec()));
    }

    match new_hash {
        Some(hash_opt) => {
            sqlx::query(
                "UPDATE autopublish_settings
                 SET enabled = $1, quiet_hours_enabled = $2, quiet_start_hour = $3,
                     quiet_end_hour = $4, min_interval_minutes = $5, default_utm_campaign = $6,
                     dzen_feed_enabled = $7, dzen_feed_title = $8, dzen_feed_description = $9,
                     dzen_token_hash = $10, updated_at = now()
                 WHERE singleton = true",
            )
            .bind(form.enabled.is_some())
            .bind(form.quiet_hours_enabled.is_some())
            .bind(form.quiet_start_hour)
            .bind(form.quiet_end_hour)
            .bind(form.min_interval_minutes)
            .bind(form.default_utm_campaign.trim())
            .bind(form.dzen_feed_enabled.is_some())
            .bind(form.dzen_feed_title.trim())
            .bind(form.dzen_feed_description.trim())
            .bind(hash_opt)
            .execute(&state.db)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE autopublish_settings
                 SET enabled = $1, quiet_hours_enabled = $2, quiet_start_hour = $3,
                     quiet_end_hour = $4, min_interval_minutes = $5, default_utm_campaign = $6,
                     dzen_feed_enabled = $7, dzen_feed_title = $8, dzen_feed_description = $9,
                     updated_at = now()
                 WHERE singleton = true",
            )
            .bind(form.enabled.is_some())
            .bind(form.quiet_hours_enabled.is_some())
            .bind(form.quiet_start_hour)
            .bind(form.quiet_end_hour)
            .bind(form.min_interval_minutes)
            .bind(form.default_utm_campaign.trim())
            .bind(form.dzen_feed_enabled.is_some())
            .bind(form.dzen_feed_title.trim())
            .bind(form.dzen_feed_description.trim())
            .execute(&state.db)
            .await?;
        }
    }

    state.cache.bump_autopublish();
    state.cache.bump_content();
    Ok(Redirect::to("/admin/autopublish?notice=settings_saved"))
}

#[derive(Deserialize)]
pub struct UpsertChannelForm {
    id: Option<String>,
    provider: String,
    label: String,
    target_ref: String,
    token: Option<String>,
    template_body: String,
    utm_source: String,
    attach_cover: Option<String>,
    include_link_button: Option<String>,
    button_label: String,
    enabled: Option<String>,
}

pub async fn upsert_channel(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<UpsertChannelForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let provider = form.provider.trim();
    let label = form.label.trim();
    let target_ref = form.target_ref.trim();
    let edit_id = form
        .id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| AppError::BadRequest("Некорректный ID канала.".into()))?;

    let effective_provider = if let Some(id) = edit_id {
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT provider FROM autopublish_channels WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
        existing.ok_or(AppError::NotFound)?
    } else {
        provider.to_owned()
    };

    if !autopublish::valid_provider(&effective_provider)
        || label.is_empty()
        || label.chars().count() > 80
        || !autopublish::valid_target_ref(&effective_provider, target_ref)
        || form.template_body.chars().count() > 2000
    {
        return Err(AppError::BadRequest(
            "Проверьте провайдера, название и идентификатор канала (VK — положительный номер сообщества, MAX — числовой chat_id, Telegram — @username или номер).".into(),
        ));
    }

    let sealed_token = if let Some(raw_token) = form.token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if raw_token.len() > 512 {
            return Err(AppError::BadRequest("Слишком длинный токен бота.".into()));
        }
        Some(autopublish::seal_token(&effective_provider, raw_token).map_err(|e| {
            AppError::BadRequest(format!("Не удалось зашифровать токен (проверьте AUTH_SETTINGS_KEY): {e}"))
        })?)
    } else {
        None
    };

    if let Some(id) = edit_id {
        sqlx::query(
            "UPDATE autopublish_channels
             SET label = $2, target_ref = $3,
                 token_ciphertext = coalesce($4, token_ciphertext),
                 template_body = $5, utm_source = $6, attach_cover = $7,
                 include_link_button = $8, button_label = $9, enabled = $10,
                 generation = uuidv7(), updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(label)
        .bind(target_ref)
        .bind(sealed_token)
        .bind(form.template_body.trim())
        .bind(form.utm_source.trim())
        .bind(form.attach_cover.is_some())
        .bind(form.include_link_button.is_some())
        .bind(form.button_label.trim())
        .bind(form.enabled.is_some())
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO autopublish_channels
                (provider, label, target_ref, token_ciphertext, template_body, utm_source,
                 attach_cover, include_link_button, button_label, enabled)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (provider, target_ref) DO UPDATE SET
                label = excluded.label,
                token_ciphertext = coalesce(excluded.token_ciphertext, autopublish_channels.token_ciphertext),
                template_body = excluded.template_body,
                utm_source = excluded.utm_source,
                attach_cover = excluded.attach_cover,
                include_link_button = excluded.include_link_button,
                button_label = excluded.button_label,
                enabled = excluded.enabled,
                generation = uuidv7(),
                updated_at = now()",
        )
        .bind(&effective_provider)
        .bind(label)
        .bind(target_ref)
        .bind(sealed_token)
        .bind(form.template_body.trim())
        .bind(form.utm_source.trim())
        .bind(form.attach_cover.is_some())
        .bind(form.include_link_button.is_some())
        .bind(form.button_label.trim())
        .bind(form.enabled.is_some())
        .execute(&state.db)
        .await?;
    }

    state.cache.bump_autopublish();
    Ok(Redirect::to("/admin/autopublish?notice=channel_saved"))
}

pub async fn delete_channel(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let deleted = sqlx::query("DELETE FROM autopublish_channels WHERE id=$1
        AND NOT EXISTS (SELECT FROM autopublish_outbox WHERE channel_id=$1)")
        .bind(id).execute(&state.db).await?;
    if deleted.rows_affected()==0 {
        return Err(AppError::BadRequest("Канал с историей отправок можно только отключить.".into()));
    }
    state.cache.bump_autopublish();
    Ok(Redirect::to("/admin/autopublish?notice=channel_deleted"))
}

#[derive(Deserialize)]
pub struct ToggleChannelForm {
    enabled: String,
}

pub async fn toggle_channel(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ToggleChannelForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let next_enabled = form.enabled == "1" || form.enabled == "true";
    let res = sqlx::query(
        "UPDATE autopublish_channels
         SET enabled = $2, generation = uuidv7(), updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next_enabled)
    .execute(&state.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    state.cache.bump_autopublish();

    if headers.contains_key("hx-request") {
        let badge = if next_enabled {
            "<strong class=\"text-emerald-700\">Активен</strong>"
        } else {
            "<strong class=\"text-amber-700\">Приостановлен</strong>"
        };
        let next_val = if next_enabled { "0" } else { "1" };
        let btn_label = if next_enabled { "Приостановить" } else { "Включить" };
        let btn_cls = if next_enabled { "secondary-button" } else { "primary-button" };
        let html = format!(
            "<div id=\"channel-toggle-{id}\" class=\"flex items-center gap-3\">\
             <span class=\"text-xs\">{badge}</span>\
             <form method=\"post\" action=\"/admin/autopublish/channels/{id}/toggle\" \
                   hx-post=\"/admin/autopublish/channels/{id}/toggle\" hx-target=\"#channel-toggle-{id}\" hx-swap=\"outerMorph\">\
               <input type=\"hidden\" name=\"enabled\" value=\"{next_val}\">\
               <button type=\"submit\" class=\"{btn_cls} text-xs\">{btn_label}</button>\
             </form>\
             </div>"
        );
        return Ok(hx_toast(
            Html(html).into_response(),
            if next_enabled { "Канал включён" } else { "Канал приостановлен" },
            "success",
        ));
    }
    Ok(Redirect::to("/admin/autopublish?notice=channel_toggled").into_response())
}

#[derive(Deserialize)]
pub struct RouteEdgeForm {
    source_kind: String,
    category_slug: String,
    channel_id: Uuid,
    priority: i32,
    delay_minutes: i32,
    auto_publish: Option<String>,
}

pub async fn add_route(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<RouteEdgeForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !matches!(
        form.source_kind.as_str(),
        "news" | "module_new" | "blog" | "module_release" | "forum_digest" | "exchange_top"
    ) || !(0..=1440).contains(&form.delay_minutes)
    {
        return Err(AppError::BadRequest("Проверьте параметры правила маршрутизации.".into()));
    }
    sqlx::query(
        "INSERT INTO autopublish_route_graph
            (source_kind, category_slug, channel_id, priority, auto_publish, delay_minutes)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (source_kind, category_slug, channel_id) DO UPDATE SET
            priority = excluded.priority,
            auto_publish = excluded.auto_publish,
            delay_minutes = excluded.delay_minutes,
            enabled = true",
    )
    .bind(form.source_kind.trim())
    .bind(form.category_slug.trim())
    .bind(form.channel_id)
    .bind(form.priority.clamp(1, 1000))
    .bind(form.auto_publish.is_some())
    .bind(form.delay_minutes)
    .execute(&state.db)
    .await?;

    state.cache.bump_autopublish();
    Ok(Redirect::to("/admin/autopublish?notice=route_saved"))
}

pub async fn delete_route(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    sqlx::query("DELETE FROM autopublish_route_graph WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    state.cache.bump_autopublish();
    Ok(Redirect::to("/admin/autopublish?notice=route_deleted"))
}

#[derive(Deserialize)]
pub struct ReconcileForm {
    decision: String,
    remote_id: String,
}

pub async fn reconcile(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ReconcileForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state,&headers)?;
    if actor.user_id != super::admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let remote = form.remote_id.trim();
    let found = match form.decision.as_str() {
        "found" if !remote.is_empty() && remote.len() <= 256
            && remote.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)) => true,
        "absent" if remote.is_empty() => false,
        _ => return Err(AppError::BadRequest("Укажите ID найденного поста или оставьте поле пустым при подтверждённом отсутствии.".into())),
    };
    let changed = sqlx::query(
        "WITH verified AS (
            UPDATE autopublish_outbox SET verified_by=$2, verified_at=now(), updated_at=now(),
              status=CASE WHEN $3 THEN 'published' ELSE 'cancelled' END,
              published_at=CASE WHEN $3 THEN now() END, external_message_id=$4,
              last_error=CASE WHEN $3 THEN '' ELSE 'Владелец подтвердил отсутствие поста' END
            WHERE id=$1 AND status='unknown'
            RETURNING channel_id)
         UPDATE autopublish_channels c SET sent_count=sent_count+($3::boolean)::int,
           last_published_at=CASE WHEN $3 THEN now() ELSE last_published_at END
         FROM verified WHERE c.id=verified.channel_id"
    ).bind(id).bind(actor.user_id).bind(found).bind(remote).execute(&state.db).await?;
    if changed.rows_affected()==0 {
        return Err(AppError::BadRequest("Состояние уже изменилось. Обновите очередь.".into()));
    }
    Ok(Redirect::to("/admin/autopublish#autopublish-outbox-rows"))
}

pub async fn retry_outbox(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != super::admin_access::OWNER { return Err(AppError::Forbidden); }
    let updated: Option<(String, String, String)> = sqlx::query_as(
        "UPDATE autopublish_outbox o
         SET status = 'queued', attempts = 0, next_run_at = now(), last_error = '', updated_at = now()
         FROM autopublish_channels c
         WHERE o.id = $1 AND o.channel_id = c.id AND o.status IN ('failed', 'skipped', 'cancelled')
         RETURNING c.label, c.provider, o.source_kind",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    let Some((channel_label, provider, source_kind)) = updated else {
        return Err(AppError::NotFound);
    };

    state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
        id: id.to_string(),
        channel_label,
        provider,
        source_kind,
        status: "queued".into(),
        external_url: String::new(),
        last_error: String::new(),
    });

    if headers.contains_key("hx-request") {
        let outbox = load_outbox(&state).await?;
        let html = AdminAutopublishOutboxPartial { outbox }
            .render()
            .map_err(anyhow::Error::from)?;
        return Ok(hx_toast(
            Html(html).into_response(),
            "Пост возвращён в очередь отправки",
            "info",
        ));
    }
    Ok(Redirect::to("/admin/autopublish?notice=retried").into_response())
}

pub async fn cancel_outbox(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let cancelled: Option<(String, String, String)> = sqlx::query_as(
        "UPDATE autopublish_outbox o
         SET status = 'cancelled', last_error = 'Отменено администратором', updated_at = now()
         FROM autopublish_channels c
         WHERE o.id = $1 AND o.channel_id = c.id AND o.status = 'queued'
         RETURNING c.label, c.provider, o.source_kind",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    let Some((channel_label, provider, source_kind)) = cancelled else {
        return Err(AppError::NotFound);
    };

    state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
        id: id.to_string(),
        channel_label,
        provider,
        source_kind,
        status: "cancelled".into(),
        external_url: String::new(),
        last_error: "Отменено администратором".into(),
    });

    if headers.contains_key("hx-request") {
        let outbox = load_outbox(&state).await?;
        let html = AdminAutopublishOutboxPartial { outbox }
            .render()
            .map_err(anyhow::Error::from)?;
        return Ok(hx_toast(
            Html(html).into_response(),
            "Публикация в очереди отменена",
            "info",
        ));
    }
    Ok(Redirect::to("/admin/autopublish?notice=cancelled").into_response())
}

pub async fn test_channel(
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    autopublish::send_test_post(&state, id).await?;

    if headers.contains_key("hx-request") {
        let outbox = load_outbox(&state).await?;
        let html = AdminAutopublishOutboxPartial { outbox }
            .render()
            .map_err(anyhow::Error::from)?;
        return Ok(hx_toast(
            Html(html).into_response(),
            "Тестовый пост поставлен в очередь",
            "success",
        ));
    }
    Ok(Redirect::to("/admin/autopublish?notice=test_queued").into_response())
}

// ============================================================================
// ADMIN LIVE WEBSOCKET: /admin/autopublish/ws
// ============================================================================

pub async fn admin_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(_actor): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен для WebSocket-подключения.",
        "autopublish_ws_cap",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_admin_ws(socket, state, permit)
    }))
}

async fn serve_admin_ws(
    mut socket: WebSocket,
    state: AppState,
    _permit: OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_autopublish();
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            evt = sub.recv() => {
                match evt {
                    Ok(ev) => {
                        if let Ok(json) = serde_json::to_string(&ev)
                            && socket.send(WsMessage::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"ap"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(d))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(d)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Text(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Binary(_))) => {}
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}
