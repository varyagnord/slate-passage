use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{ai_provider, newsroom as newsroom_svc},
    state::AppState,
};
use askama::Template;
use axum::{
    Extension, Form,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{
        Html, IntoResponse, Redirect, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use miropencart_templates::{
    NewsConfig, NewsRun, NewsSourceView, NewsroomLivePartialTemplate, NewsroomStats,
    NewsroomTemplate,
};
use sqlx::types::Json;
use std::convert::Infallible;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

const CURATED_RU_ECOM_RULES: &[&str] = &[
    "github.com/opencart/opencart",
    "github.com/ocStore/ocStore",
    "www.php.net",
    "php.net",
    "www.opencart.com",
    "www.nalog.gov.ru",
    "www.cbr.ru",
    "habr.com/ru",
    "oborot.ru",
    "e-pepper.ru",
    "new-retail.ru",
    "www.retail.ru",
    "retail.ru",
    "vc.ru",
    "datainsight.ru",
    "xn--80ajghhoc2aj1c8b.xn--p1ai",
    "yookassa.ru",
    "www.cdek.ru",
    "cdek.ru",
    "shopolog.ru",
    "t-j.ru",
];

const CURATED_RU_ECOM_FEEDS: &[&str] = &[
    "https://github.com/opencart/opencart/releases.atom",
    "https://github.com/ocStore/ocStore/releases.atom",
    "https://www.php.net/releases/feed.php",
    "https://habr.com/ru/rss/hubs/e_commerce/articles/all/?fl=ru",
    "https://oborot.ru/rss/",
    "https://e-pepper.ru/feed/",
    "https://new-retail.ru/rss/",
    "https://www.retail.ru/rss/news/",
];

fn split_run_note(note: &str) -> (String, String) {
    let mut stat_parts = Vec::new();
    let mut rest_parts = Vec::new();
    for segment in note.split(" · ").map(str::trim).filter(|s| !s.is_empty()) {
        if rest_parts.is_empty()
            && (segment.starts_with("Ссылок ")
                || segment.starts_with("проверено ")
                || segment.starts_with("Источников "))
        {
            stat_parts.push(segment);
        } else {
            rest_parts.push(segment);
        }
    }
    (stat_parts.join(" · "), rest_parts.join(" · "))
}

fn weekday_ru(day: i32) -> &'static str {
    match day {
        1 => "понедельник",
        2 => "вторник",
        3 => "среда",
        4 => "четверг",
        5 => "пятница",
        6 => "суббота",
        7 => "воскресенье",
        _ => "пятница",
    }
}

fn to_ascii_json_header(value: &serde_json::Value) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + 32);
    for ch in raw.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                use std::fmt::Write;
                let _ = write!(&mut out, "\\u{:04x}", unit);
            }
        }
    }
    out
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

struct DeskSnapshot {
    revision: i64,
    c: NewsConfig,
    password: bool,
    key: bool,
    stats: NewsroomStats,
    rows: Vec<NewsRun>,
}

/// Loads config, 7-day summary, and last 20 runs concurrently via `tokio::try_join!`.
async fn load_desk_snapshot(state: &AppState, admin_id: Uuid) -> Result<DeskSnapshot, AppError> {
    let cfg_fut = sqlx::query_as::<_, (i64, Json<NewsConfig>, bool, bool)>(
        "SELECT revision, config, mail_secret IS NOT NULL, search_secret IS NOT NULL FROM newsroom",
    )
    .fetch_one(&state.db);

    let stats_fut = sqlx::query_as::<_, (i64, i64, i64, bool)>(
        "SELECT
            count(*) FILTER (WHERE created_at >= now() - interval '7 days' AND status='done' AND (draft_id IS NOT NULL OR news_slug IS NOT NULL)),
            count(*) FILTER (WHERE created_at >= now() - interval '7 days' AND status='done' AND mode <> 'preview' AND draft_id IS NULL AND news_slug IS NULL),
            count(*) FILTER (WHERE created_at >= now() - interval '7 days' AND status='failed'),
            EXISTS(SELECT FROM newsroom_runs WHERE status IN ('queued','running'))
         FROM newsroom_runs",
    )
    .fetch_one(&state.db);

    let rows_fut = sqlx::query_as::<_, (String, String, String, String, String, serde_json::Value)>(
        "SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),
                CASE status
                    WHEN 'failed' THEN 'Ошибка'
                    WHEN 'running' THEN 'В работе'
                    WHEN 'queued' THEN 'В очереди'
                    WHEN 'done' THEN CASE
                        WHEN mode='preview' THEN 'Обзор'
                        WHEN news_slug IS NOT NULL THEN 'Опубликовано'
                        WHEN draft_id IS NULL THEN 'Пропуск'
                        WHEN mode='digest' THEN 'Дайджест'
                        ELSE 'Черновик'
                    END
                END,
                CASE status
                    WHEN 'failed' THEN 'error'
                    WHEN 'running' THEN 'active'
                    WHEN 'queued' THEN 'active'
                    WHEN 'done' THEN CASE
                        WHEN mode='preview' THEN 'preview'
                        WHEN news_slug IS NOT NULL THEN 'ready'
                        WHEN draft_id IS NULL THEN 'skip'
                        WHEN mode='digest' THEN 'digest'
                        ELSE 'ready'
                    END
                END,
                note,
                CASE WHEN owner_id=$1 THEN coalesce(news_slug,draft_id::text,'') ELSE '' END,
                sources
         FROM newsroom_runs ORDER BY created_at DESC LIMIT 20",
    )
    .bind(admin_id)
    .fetch_all(&state.db);

    let ((revision, Json(c), password, key), (drafts_7d, skips_7d, errors_7d, has_active), raw_rows) =
        tokio::try_join!(cfg_fut, stats_fut, rows_fut)?;

    let rows = raw_rows
        .into_iter()
        .map(|(time, status, status_kind, note, draft, items)| {
            let (stats_line, summary) = split_run_note(&note);
            let mut selected_sources = Vec::new();
            let mut other_sources = Vec::new();
            for a in items.as_array().into_iter().flatten() {
                let is_selected = a["selected"] == true;
                let date = a["date"].as_str().unwrap_or_default();
                let channel = a["channel"].as_str().unwrap_or_default();
                let meta = match (date.is_empty(), channel.is_empty()) {
                    (false, false) => format!("{date} · {channel}"),
                    (false, true) => date.to_owned(),
                    (true, false) => channel.to_owned(),
                    (true, true) => String::new(),
                };
                let view = NewsSourceView {
                    url: a["url"].as_str().unwrap_or_default().into(),
                    title: a["title"].as_str().unwrap_or_default().into(),
                    meta,
                    quote: a["quote"].as_str().unwrap_or_default().into(),
                };
                if is_selected {
                    selected_sources.push(view);
                } else {
                    other_sources.push(view);
                }
            }
            NewsRun {
                time,
                status,
                status_kind,
                stats_line,
                summary,
                draft,
                selected_sources,
                other_sources,
            }
        })
        .collect();

    let stats = NewsroomStats {
        drafts_7d,
        skips_7d,
        errors_7d,
        has_active,
        weekday_label: weekday_ru(c.digest_weekday).to_owned(),
    };

    Ok(DeskSnapshot {
        revision,
        c,
        password,
        key,
        stats,
        rows,
    })
}

pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let snap = load_desk_snapshot(&state, admin.user_id).await?;
    Ok(HtmlTemplate(NewsroomTemplate {
        lang,
        revision: snap.revision,
        c: snap.c,
        password: snap.password,
        key: snap.key,
        stats: snap.stats,
        rows: snap.rows,
    }))
}

/// Real-time Axum SSE stream pushing PG 19 LISTEN/NOTIFY + ChatHub newsroom run transitions
/// directly into open `/admin/newsroom` tabs without polling or page reloads.
pub async fn stream(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let rx = state.chat_hub.subscribe_newsroom_admin();
    let events = futures_util::stream::unfold(
        (rx, permit, false),
        |(mut rx, permit, sent_hello)| async move {
            if !sent_hello {
                let ev = Ok::<Event, Infallible>(
                    Event::default().event("connected").data(r#"{"ok":true}"#),
                );
                return Some((ev, (rx, permit, true)));
            }
            loop {
                match rx.recv().await {
                    Ok(evt) => {
                        let data = serde_json::to_string(&evt)
                            .unwrap_or_else(|_| r#"{"type":"run_updated"}"#.to_owned());
                        let ev = Ok::<Event, Infallible>(
                            Event::default().event("newsroom").data(data),
                        );
                        return Some((ev, (rx, permit, true)));
                    }
                    Err(RecvError::Lagged(_)) => {
                        let ev = Ok::<Event, Infallible>(
                            Event::default().event("newsroom").data(r#"{"type":"sync"}"#),
                        );
                        return Some((ev, (rx, permit, true)));
                    }
                    Err(RecvError::Closed) => return None,
                }
            }
        },
    );
    let mut response = Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response.headers_mut().insert(
        "cache-control",
        HeaderValue::from_static("private, no-store, no-transform"),
    );
    Ok(response)
}

#[derive(serde::Deserialize)]
pub struct FormData {
    revision: i64,
    action: String,
    password: Option<String>,
    key: Option<String>,
    forget_password: Option<String>,
    forget_key: Option<String>,
    #[serde(default)]
    daily: bool,
    #[serde(default)]
    publish_daily: bool,
    #[serde(default)]
    digest_weekly: bool,
    digest_weekday: Option<i32>,
    #[serde(default)]
    covers: bool,
    #[serde(default)]
    follow: bool,
    hour: Option<i32>,
    days: Option<i32>,
    #[serde(default)]
    mail: bool,
    host: Option<String>,
    senders: Option<String>,
    #[serde(default)]
    web: bool,
    #[serde(default)]
    plan_query: bool,
    #[serde(default)]
    yandex: bool,
    folder: Option<String>,
    query: Option<String>,
    rules: Option<String>,
    feeds: Option<String>,
    links: Option<String>,
    instructions: Option<String>,
}

fn merge_lines(existing: &str, additions: &[&str], limit: usize) -> String {
    let mut list: Vec<String> = existing.split_whitespace().map(str::to_owned).collect();
    for item in additions {
        if list.len() >= limit {
            break;
        }
        if !list.iter().any(|x| x == item) {
            list.push((*item).to_owned());
        }
    }
    list.join("
")
}

pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<FormData>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let is_htmx = headers.get("hx-request").is_some_and(|v| v == "true");
    let mut tx = state.db.begin().await?;
    let Some((has_mail, has_key, old_host, Json(mut current_cfg))) = sqlx::query_as::<
        _,
        (bool, bool, String, Json<NewsConfig>),
    >(
        "SELECT mail_secret IS NOT NULL, search_secret IS NOT NULL, config->>'host', config FROM newsroom WHERE revision=$1 FOR UPDATE",
    )
    .bind(f.revision)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(AppError::EditConflict);
    };
    let bad = || {
        AppError::BadRequest(
            "Проверьте адреса, ключи выбранных источников, период и правила редакции.".into(),
        )
    };
    let mut queued_run_id: Option<Uuid> = None;
    let toast_msg: &'static str = match f.action.as_str() {
        "preview" | "draft" | "digest" => {
            let inserted: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO newsroom_runs(owner_id,revision,mode) VALUES($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id",
            )
            .bind(admin.user_id)
            .bind(f.revision)
            .bind(&f.action)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(run_id) = inserted else {
                let msg = if f.action == "digest" {
                    "Дайджест за эту неделю уже собран или редакция сейчас выполняет задание."
                } else {
                    "Редакция уже выполняет задание. Дождитесь завершения — журнал обновится автоматически."
                };
                return Err(AppError::BadRequest(msg.into()));
            };
            queued_run_id = Some(run_id);
            match f.action.as_str() {
                "preview" => "Проверка лент запущена — результаты появятся автоматически.",
                "digest" => "Сборка еженедельного дайджеста запущена.",
                _ => "Подготовка черновика запущена — статус обновится в реальном времени.",
            }
        }
        "preset_ru_ecom" => {
            current_cfg.rules = merge_lines(&current_cfg.rules, CURATED_RU_ECOM_RULES, 60);
            current_cfg.feeds = merge_lines(&current_cfg.feeds, CURATED_RU_ECOM_FEEDS, 20);
            sqlx::query("UPDATE newsroom SET owner_id=$1, revision=revision+1, config=$2")
                .bind(admin.user_id)
                .bind(Json(current_cfg))
                .execute(&mut *tx)
                .await?;
            "Источники РФ e-commerce и OpenCart добавлены."
        }
        "save" => {
            let digest_weekday = f.digest_weekday.unwrap_or(5);
            let c = NewsConfig {
                follow: f.follow,
                covers: f.covers,
                daily: f.daily,
                publish_daily: f.publish_daily,
                digest_weekly: f.digest_weekly,
                digest_weekday,
                hour: f.hour.ok_or_else(bad)?,
                days: f.days.ok_or_else(bad)?,
                mail: f.mail,
                host: f.host.ok_or_else(bad)?,
                senders: f.senders.unwrap_or_default(),
                web: f.web,
                plan_query: f.plan_query,
                yandex: f.yandex,
                folder: f.folder.unwrap_or_default(),
                query: f.query.unwrap_or_default(),
                rules: f.rules.ok_or_else(bad)?,
                feeds: f.feeds.unwrap_or_default(),
                links: f.links.unwrap_or_default(),
                instructions: f.instructions.ok_or_else(bad)?,
            };
            let secret = |s: Option<String>| {
                s.filter(|s| !s.is_empty())
                    .map(|s| ai_provider::seal(&s).map_err(|_| bad()))
                    .transpose()
            };
            let pass = secret(f.password)?;
            let key = secret(f.key)?;
            let fp = f.forget_password.is_some();
            let fk = f.forget_key.is_some();
            if has_mail && c.host != old_host && pass.is_none() && !fp {
                return Err(AppError::BadRequest(
                    "При смене почтового сервера введите новый пароль или удалите сохранённый."
                        .into(),
                ));
            }
            if !(0..24).contains(&c.hour)
                || !(1..=7).contains(&c.digest_weekday)
                || !(1..=90).contains(&c.days)
                || c.instructions.trim().is_empty()
                || c.instructions.len() > 8000
                || c.rules.trim().is_empty()
                || c.rules.split_whitespace().count() > 60
                || c.rules
                    .split_whitespace()
                    .any(|r| !r.contains('.') || r.contains("://") || r.contains('*'))
                || c.feeds.split_whitespace().count() > 20
                || c.links.split_whitespace().count() > 15
                || c.feeds
                    .split_whitespace()
                    .chain(c.links.split_whitespace())
                    .any(|x| {
                        !x.starts_with("https://")
                            || !c.rules.split_whitespace().any(|r| {
                                format!("{}/", &x[8..]).starts_with(&format!(
                                    "{}/",
                                    r.trim_end_matches('/')
                                ))
                            })
                    })
                || c.query.len() > 500
                || ((c.web || c.yandex) && c.query.trim().is_empty())
                || !matches!(
                    c.host.as_str(),
                    "mail.master83.ru" | "imap.yandex.ru" | "imap.mail.ru"
                )
                || c.mail && (fp || (!has_mail && pass.is_none()) || !c.senders.contains('@'))
                || c.yandex
                    && (fk || (!has_key && key.is_none()) || c.folder.trim().is_empty())
            {
                return Err(bad());
            }
            sqlx::query(
                "UPDATE newsroom
                 SET owner_id=$1, revision=revision+1, config=$2,
                     mail_secret=CASE WHEN $3 THEN NULL ELSE coalesce($4,mail_secret) END,
                     search_secret=CASE WHEN $5 THEN NULL ELSE coalesce($6,search_secret) END",
            )
            .bind(admin.user_id)
            .bind(Json(c))
            .bind(fp)
            .bind(pass)
            .bind(fk)
            .bind(key)
            .execute(&mut *tx)
            .await?;
            "Настройки редакции сохранены."
        }
        _ => return Err(bad()),
    };
    tx.commit().await?;

    // Instant <50ms wakeup of PG LISTEN worker + live SSE broadcast
    if let Some(run_id) = queued_run_id {
        newsroom_svc::notify_event(&state, run_id, "queued", "В очереди", "", true).await;
    }

    if is_htmx {
        let snap = load_desk_snapshot(&state, admin.user_id).await?;
        let live_html = NewsroomLivePartialTemplate {
            c: snap.c.clone(),
            stats: snap.stats,
            rows: snap.rows,
        }
        .render()
        .map_err(|e| AppError::Internal(e.into()))?;

        let mut body = format!(
            r##"<hx-partial hx-target="#nr-live-region" hx-swap="outerMorph transition:true">{live_html}</hx-partial>             <hx-partial hx-target="#nr-revision-actions" hx-swap="outerHTML"><input id="nr-revision-actions" type="hidden" name="revision" value="{rev}"></hx-partial>             <hx-partial hx-target="#nr-revision-settings" hx-swap="outerHTML"><input id="nr-revision-settings" type="hidden" name="revision" value="{rev}"></hx-partial>"##,
            rev = snap.revision
        );
        if f.action == "preset_ru_ecom" {
            body.push_str(&format!(
                r##"<hx-partial hx-target="#nr-rules-field" hx-swap="outerHTML"><textarea id="nr-rules-field" name="rules" class="field-input mt-1" rows="5" required>{}</textarea></hx-partial>                 <hx-partial hx-target="#nr-feeds-field" hx-swap="outerHTML"><textarea id="nr-feeds-field" name="feeds" class="field-input mt-1" rows="4">{}</textarea></hx-partial>"##,
                escape_html(&snap.c.rules),
                escape_html(&snap.c.feeds),
            ));
        }

        let trigger = to_ascii_json_header(&serde_json::json!({
            "miro:toast": { "message": toast_msg, "tone": "success" },
            "miro:newsroom-saved": { "action": f.action, "revision": snap.revision }
        }));
        let mut resp = Html(body).into_response();
        if let Ok(val) = HeaderValue::from_str(&trigger) {
            resp.headers_mut().insert("HX-Trigger", val);
        }
        return Ok(resp);
    }

    Ok(Redirect::to("/admin/newsroom").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_json_header_is_valid_http_header_and_roundtrips_cyrillic() {
        let payload = serde_json::json!({
            "miro:toast": { "message": "Настройки редакции сохранены.", "tone": "success" }
        });
        let encoded = to_ascii_json_header(&payload);
        assert!(HeaderValue::from_str(&encoded).is_ok());
        let decoded: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded["miro:toast"]["message"], "Настройки редакции сохранены.");
    }
}
