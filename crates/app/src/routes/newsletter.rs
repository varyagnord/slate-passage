use std::convert::Infallible;

use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use miropencart_templates::{
    AdminNewsletterIssueRow, AdminNewsletterLivePartialTemplate, AdminNewsletterPreviewItem,
    AdminNewsletterSettingsView, AdminNewsletterStatsView, AdminNewsletterSubscriberRow,
    AdminNewsletterSurfaceRow, AdminNewsletterTemplate, NewsletterPreferencesTemplate,
    NewsletterSubscribeResultTemplate,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        mail,
        newsletter::{
            self, CONSENT_VERSION, DigestItem, NewsletterSettings, RecommendedModule,
        },
    },
    state::AppState,
};

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn mask_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_owned();
    };
    let mut chars = local.chars();
    let first = chars.next().unwrap_or('*');
    let second = chars.next();
    match second {
        Some(c) if local.chars().count() > 2 => format!("{first}{c}***@{domain}"),
        _ => format!("{first}***@{domain}"),
    }
}

fn issue_kind_label(kind: &str) -> &'static str {
    match kind {
        "weekly_digest" => "Еженедельный дайджест",
        "site_news" => "Новости площадки",
        "exchange_demand" => "Спрос и Биржа",
        _ => "Спецвыпуск",
    }
}

fn issue_status_label(status: &str) -> &'static str {
    match status {
        "draft" => "Черновик",
        "scheduled" => "Запланирован",
        "sending" => "Идёт отправка",
        "sent" => "Отправлен",
        "cancelled" => "Отменён",
        _ => "Неизвестно",
    }
}

fn sub_status_label(status: &str) -> &'static str {
    match status {
        "active" => "Активен",
        "pending" => "Ждёт подтверждения",
        "paused" => "На паузе (90д)",
        "unsubscribed" => "Отписан",
        "bounced" => "Ошибка доставки",
        "complained" => "Жалоба",
        _ => "Неизвестно",
    }
}

fn surface_label(surface: &str) -> &'static str {
    match surface {
        "blog_article" => "Конец статьи блога",
        "inline_guide" => "Врезка внутри гайда",
        "blog_index" => "Шапка блога",
        "news_index" => "Страница новостей",
        "footer" => "Подвал сайта",
        "account_prefs" => "Личный кабинет",
        "seller_prefs" => "Кабинет автора",
        "register" => "Регистрация",
        "checkout_done" => "После заказа",
        "admin_manual" => "Админка",
        _ => "Сайт",
    }
}

// ============================================================================
// PUBLIC SUBSCRIBE (HTMX 4 inline + progressive non-JS fallback)
// ============================================================================

#[derive(Deserialize)]
pub struct SubscribeForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    source_surface: Option<String>,
    #[serde(default)]
    topic_digest_blog: Option<String>,
    #[serde(default)]
    topic_site_news: Option<String>,
    #[serde(default)]
    topic_exchange_demand: Option<String>,
    #[serde(default)]
    cadence: Option<String>,
    /// Silent anti-bot honeypot (must stay empty for humans).
    #[serde(default)]
    website: String,
    #[serde(default)]
    next: Option<String>,
}

pub async fn subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Form(form): Form<SubscribeForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let surface = newsletter::valid_source_surface(form.source_surface.as_deref());
    let htmx = is_htmx(&headers);

    if !form.website.trim().is_empty() {
        return Ok(subscribe_response(
            htmx,
            form.next.as_deref(),
            true,
            "pending",
            "Проверьте почту",
            "Если адрес указан верно, мы отправили письмо для подтверждения подписки.",
            surface,
        ));
    }

    let settings = newsletter::load_settings_cached(&state).await?;
    if !settings.enabled {
        return Ok(subscribe_response(
            htmx,
            form.next.as_deref(),
            false,
            "error",
            "Подписка временно на паузе",
            "Почтовые рассылки временно приостановлены. Вы можете читать нас через RSS или Telegram.",
            surface,
        ));
    }

    let current_user = customer::current(&state, &headers).await?;
    let cadence = newsletter::valid_cadence(form.cadence.as_deref());

    let has_any_topic_param = form.topic_digest_blog.is_some()
        || form.topic_site_news.is_some()
        || form.topic_exchange_demand.is_some();
    let topic_digest = if has_any_topic_param {
        form.topic_digest_blog.is_some()
    } else {
        true
    };
    let topic_news = if has_any_topic_param {
        form.topic_site_news.is_some()
    } else {
        true
    };
    let topic_demand = form.topic_exchange_demand.is_some();

    let (normalized_email, instant_confirm, linked_user_id) = match (&current_user, form.email.trim()) {
        (Some(u), "") => {
            let Some(ref ue) = u.email else {
                return Ok(subscribe_response(
                    htmx,
                    form.next.as_deref(),
                    false,
                    "error",
                    "Укажите e-mail",
                    "В вашем профиле пока не привязана почта — введите адрес в поле выше.",
                    surface,
                ));
            };
            let Some(clean) = mail::email_address(ue) else {
                return Ok(subscribe_response(
                    htmx,
                    form.next.as_deref(),
                    false,
                    "error",
                    "Некорректный e-mail",
                    "Проверьте адрес электронной почты в настройках профиля.",
                    surface,
                ));
            };
            (clean, u.email_verified, Some(u.id))
        }
        (maybe_u, raw) => {
            let Some(clean) = mail::email_address(raw) else {
                return Ok(subscribe_response(
                    htmx,
                    form.next.as_deref(),
                    false,
                    "error",
                    "Проверьте формат e-mail",
                    "Введите корректный адрес электронной почты, например name@shop.ru.",
                    surface,
                ));
            };
            let matches_verified = maybe_u.as_ref().is_some_and(|u| {
                u.email_verified
                    && u.email
                        .as_deref()
                        .and_then(mail::email_address)
                        .is_some_and(|ue| ue == clean)
            });
            let uid = if matches_verified {
                maybe_u.as_ref().map(|u| u.id)
            } else {
                None
            };
            (clean, matches_verified, uid)
        }
    };

    if instant_confirm {
        sqlx::query(
            "INSERT INTO newsletter_subscriptions
                (user_id, email, status, topic_digest_blog, topic_site_news, topic_exchange_demand,
                 cadence, lang, source_surface, consent_version, consent_given_at,
                 confirmed_at, confirm_expires_at, unsubscribed_at, last_engaged_at, updated_at)
             VALUES ($1, $2, 'active', $3, $4, $5, $6, $7, $8, $9, now(), now(), NULL, NULL, now(), now())
             ON CONFLICT (email) DO UPDATE
               SET user_id = coalesce(newsletter_subscriptions.user_id, excluded.user_id),
                   status = CASE WHEN newsletter_subscriptions.status = 'complained' THEN 'complained' ELSE 'active' END,
                   topic_digest_blog = excluded.topic_digest_blog,
                   topic_site_news = excluded.topic_site_news,
                   topic_exchange_demand = excluded.topic_exchange_demand,
                   cadence = excluded.cadence,
                   consent_version = excluded.consent_version,
                   consent_given_at = now(),
                   confirmed_at = coalesce(newsletter_subscriptions.confirmed_at, now()),
                   unsubscribed_at = NULL,
                   last_engaged_at = now(),
                   updated_at = now()",
        )
        .bind(linked_user_id)
        .bind(&normalized_email)
        .bind(topic_digest)
        .bind(topic_news)
        .bind(topic_demand)
        .bind(cadence)
        .bind(&lang)
        .bind(surface)
        .bind(CONSENT_VERSION)
        .execute(&state.db)
        .await?;

        state.cache.invalidate_newsletter();
        return Ok(subscribe_response(
            htmx,
            form.next.as_deref(),
            true,
            "success",
            "Вы подписаны на дайджест!",
            "Раз в неделю пришлём главное по OpenCart, e-commerce и новости площадки. Отписаться можно в 1 клик в письме или в ЛК.",
            surface,
        ));
    }

    let can_send = state
        .cache
        .allow_newsletter_confirm_send(&normalized_email)
        .await;

    let (confirm_token, unsub_token, current_status): (Uuid, Uuid, String) = sqlx::query_as(
        "INSERT INTO newsletter_subscriptions
            (email, status, topic_digest_blog, topic_site_news, topic_exchange_demand,
             cadence, lang, source_surface, consent_version, consent_given_at,
             confirm_token, confirm_expires_at, updated_at)
         VALUES ($1, 'pending', $2, $3, $4, $5, $6, $7, $8, now(),
                 gen_random_uuid(), now() + interval '72 hours', now())
         ON CONFLICT (email) DO UPDATE
           SET status = CASE
                   WHEN newsletter_subscriptions.status IN ('active', 'complained') THEN newsletter_subscriptions.status
                   ELSE 'pending'
               END,
               topic_digest_blog = excluded.topic_digest_blog,
               topic_site_news = excluded.topic_site_news,
               topic_exchange_demand = excluded.topic_exchange_demand,
               cadence = excluded.cadence,
               consent_version = excluded.consent_version,
               consent_given_at = now(),
               confirm_token = CASE
                   WHEN newsletter_subscriptions.status = 'active' THEN newsletter_subscriptions.confirm_token
                   ELSE gen_random_uuid()
               END,
               confirm_expires_at = CASE
                   WHEN newsletter_subscriptions.status = 'active' THEN newsletter_subscriptions.confirm_expires_at
                   ELSE now() + interval '72 hours'
               END,
               updated_at = now()
         RETURNING confirm_token, unsubscribe_token, status",
    )
    .bind(&normalized_email)
    .bind(topic_digest)
    .bind(topic_news)
    .bind(topic_demand)
    .bind(cadence)
    .bind(&lang)
    .bind(surface)
    .bind(CONSENT_VERSION)
    .fetch_one(&state.db)
    .await?;

    state.cache.invalidate_newsletter();

    if current_status == "pending" && can_send {
        let origin = state.config.primary_origin.clone();
        let to = normalized_email.clone();
        let sender_name = settings.sender_name.clone();
        let reply_to = settings.reply_to_email.clone();
        tokio::spawn(async move {
            if let Err(err) = mail::send_newsletter_confirm(
                &origin,
                &to,
                confirm_token,
                unsub_token,
                &sender_name,
                &reply_to,
            )
            .await
            {
                tracing::warn!(%err, "failed to dispatch newsletter double opt-in email");
            }
        });
    }

    Ok(subscribe_response(
        htmx,
        form.next.as_deref(),
        true,
        "pending",
        "Подтвердите подписку в письме",
        "Мы отправили ссылку подтверждения на указанный e-mail (действует 72 часа). После подтверждения вы будете получать 1 дайджест в неделю с отпиской в 1 клик.",
        surface,
    ))
}

fn subscribe_response(
    htmx: bool,
    next: Option<&str>,
    ok: bool,
    tone: &str,
    heading: &str,
    message: &str,
    surface: &str,
) -> Response {
    if htmx {
        return visitor::no_store(HtmlTemplate(NewsletterSubscribeResultTemplate {
            ok,
            tone: tone.to_owned(),
            heading: heading.to_owned(),
            message: message.to_owned(),
            surface: surface.to_owned(),
        }))
        .into_response();
    }
    let fallback = next
        .filter(|p| p.starts_with('/') && !p.starts_with("//"))
        .unwrap_or("/blog");
    let sep = if fallback.contains('?') { '&' } else { '?' };
    let flag = if ok { "subscribed" } else { "error" };
    Redirect::to(&format!("{fallback}{sep}newsletter={flag}")).into_response()
}

/// Small HTMX 4 progressive fragment allowing logged-in users to subscribe in 1 click
/// without polluting guest Moka L2 cached pages.
pub async fn me_bar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<MeBarQuery>,
) -> Result<Response, AppError> {
    let surface = newsletter::valid_source_surface(q.surface.as_deref());
    let Some(user) = customer::current(&state, &headers).await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let Some(ref email) = user.email else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let existing = newsletter::load_user_state(&state.db, user.id).await?;
    let active = existing.as_ref().is_some_and(|s| s.status == "active");
    let body = if active {
        format!(
            "<div class=\"nl-status-box is-success\" role=\"status\">\
             <strong>Вы уже подписаны на дайджест</strong> ({}) · \
             <a href=\"/account/notifications#newsletter-prefs\" class=\"underline font-medium\">Настроить темы или отписаться в ЛК →</a>\
             </div>",
            mail::escape_mail_html(&mask_email(email))
        )
    } else {
        format!(
            "<form method=\"post\" action=\"/newsletter/subscribe\" hx-post=\"/newsletter/subscribe\" hx-swap=\"outerHTML\" class=\"flex flex-wrap items-center gap-3\">\
             <input type=\"hidden\" name=\"source_surface\" value=\"{surface}\">\
             <input type=\"hidden\" name=\"topic_digest_blog\" value=\"1\">\
             <input type=\"hidden\" name=\"topic_site_news\" value=\"1\">\
             <button type=\"submit\" class=\"primary-button\">Подписаться в 1 клик ({})</button>\
             <span class=\"text-xs text-(--muted)\">1 письмо в пятницу · отписка в 1 клик в письме или ЛК</span>\
             </form>",
            mail::escape_mail_html(&mask_email(email))
        )
    };
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    Ok(visitor::no_store(res).into_response())
}

#[derive(Deserialize)]
pub struct MeBarQuery {
    #[serde(default)]
    surface: Option<String>,
}

// ============================================================================
// DOUBLE OPT-IN CONFIRMATION & RFC 8058 ONE-CLICK UNSUBSCRIBE
// ============================================================================

pub async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(token): Path<Uuid>,
) -> Result<Response, AppError> {
    let is_authenticated = customer::current(&state, &headers).await?.is_some();
    let row: Option<(Uuid, String, bool, bool, bool, String, bool)> = sqlx::query_as(
        "UPDATE newsletter_subscriptions
         SET status = 'active',
             confirmed_at = coalesce(confirmed_at, now()),
             confirm_expires_at = NULL,
             unsubscribed_at = NULL,
             last_engaged_at = now(),
             updated_at = now()
         WHERE confirm_token = $1
           AND status <> 'complained'
           AND (status = 'active' OR confirm_expires_at IS NULL OR confirm_expires_at >= now())
         RETURNING unsubscribe_token, email, topic_digest_blog, topic_site_news, topic_exchange_demand, cadence, true",
    )
    .bind(token)
    .fetch_optional(&state.db)
    .await?;

    let Some((unsub_token, email, d, n, ex, cadence, _)) = row else {
        return Ok(visitor::no_store(HtmlTemplate(NewsletterPreferencesTemplate {
            lang,
            token: String::new(),
            email_masked: String::new(),
            status: "expired".to_owned(),
            mode: "expired".to_owned(),
            topic_digest_blog: false,
            topic_site_news: false,
            topic_exchange_demand: false,
            cadence: "weekly".to_owned(),
            is_authenticated,
        }))
        .into_response());
    };

    state.cache.invalidate_newsletter();
    Ok(visitor::no_store(HtmlTemplate(NewsletterPreferencesTemplate {
        lang,
        token: unsub_token.to_string(),
        email_masked: mask_email(&email),
        status: "active".to_owned(),
        mode: "confirmed".to_owned(),
        topic_digest_blog: d,
        topic_site_news: n,
        topic_exchange_demand: ex,
        cadence,
        is_authenticated,
    }))
    .into_response())
}

pub async fn unsubscribe_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(token): Path<Uuid>,
) -> Result<Response, AppError> {
    let is_authenticated = customer::current(&state, &headers).await?.is_some();
    let row: Option<(String, String, bool, bool, bool, String)> = sqlx::query_as(
        "UPDATE newsletter_subscriptions
         SET status = CASE WHEN status = 'complained' THEN 'complained' ELSE 'unsubscribed' END,
             unsubscribed_at = coalesce(unsubscribed_at, now()),
             updated_at = now()
         WHERE unsubscribe_token = $1
         RETURNING email, status, topic_digest_blog, topic_site_news, topic_exchange_demand, cadence",
    )
    .bind(token)
    .fetch_optional(&state.db)
    .await?;

    let Some((email, status, d, n, ex, cadence)) = row else {
        return Err(AppError::NotFound);
    };

    state.cache.invalidate_newsletter();
    Ok(visitor::no_store(HtmlTemplate(NewsletterPreferencesTemplate {
        lang,
        token: token.to_string(),
        email_masked: mask_email(&email),
        status,
        mode: "unsubscribed".to_owned(),
        topic_digest_blog: d,
        topic_site_news: n,
        topic_exchange_demand: ex,
        cadence,
        is_authenticated,
    }))
    .into_response())
}

/// POST `/unsubscribe/newsletter/{token}` — RFC 8058 One-Click Unsubscribe endpoint.
pub async fn unsubscribe_one_click(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Response, AppError> {
    let updated = sqlx::query(
        "UPDATE newsletter_subscriptions
         SET status = CASE WHEN status = 'complained' THEN 'complained' ELSE 'unsubscribed' END,
             unsubscribed_at = coalesce(unsubscribed_at, now()),
             updated_at = now()
         WHERE unsubscribe_token = $1",
    )
    .bind(token)
    .execute(&state.db)
    .await?
    .rows_affected();

    if updated == 0 {
        return Err(AppError::NotFound);
    }
    state.cache.invalidate_newsletter();
    Ok((StatusCode::OK, "unsubscribed").into_response())
}

#[derive(Deserialize)]
pub struct PublicPrefsForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    topic_digest_blog: Option<String>,
    #[serde(default)]
    topic_site_news: Option<String>,
    #[serde(default)]
    topic_exchange_demand: Option<String>,
    #[serde(default)]
    cadence: Option<String>,
}

pub async fn update_public_prefs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(token): Path<Uuid>,
    Form(form): Form<PublicPrefsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let is_authenticated = customer::current(&state, &headers).await?.is_some();
    let cadence = newsletter::valid_cadence(form.cadence.as_deref());

    let (next_status, d, n, ex, mode) = if form.action == "unsubscribe" {
        ("unsubscribed", false, false, false, "unsubscribed")
    } else if form.action == "resubscribe" {
        ("active", true, true, form.topic_exchange_demand.is_some(), "saved")
    } else {
        let d = form.topic_digest_blog.is_some();
        let n = form.topic_site_news.is_some();
        let ex = form.topic_exchange_demand.is_some();
        if !d && !n && !ex {
            ("unsubscribed", false, false, false, "unsubscribed")
        } else {
            ("active", d, n, ex, "saved")
        }
    };

    let row: Option<(String, String)> = sqlx::query_as(
        "UPDATE newsletter_subscriptions
         SET status = CASE WHEN status = 'complained' THEN 'complained' ELSE $2 END,
             topic_digest_blog = $3,
             topic_site_news = $4,
             topic_exchange_demand = $5,
             cadence = $6,
             confirmed_at = CASE WHEN $2 = 'active' THEN coalesce(confirmed_at, now()) ELSE confirmed_at END,
             unsubscribed_at = CASE WHEN $2 = 'unsubscribed' THEN now() ELSE NULL END,
             last_engaged_at = now(),
             updated_at = now()
         WHERE unsubscribe_token = $1
         RETURNING email, status",
    )
    .bind(token)
    .bind(next_status)
    .bind(d)
    .bind(n)
    .bind(ex)
    .bind(cadence)
    .fetch_optional(&state.db)
    .await?;

    let Some((email, status)) = row else {
        return Err(AppError::NotFound);
    };

    state.cache.invalidate_newsletter();
    Ok(visitor::no_store(HtmlTemplate(NewsletterPreferencesTemplate {
        lang,
        token: token.to_string(),
        email_masked: mask_email(&email),
        status,
        mode: mode.to_owned(),
        topic_digest_blog: d,
        topic_site_news: n,
        topic_exchange_demand: ex,
        cadence: cadence.to_owned(),
        is_authenticated,
    }))
    .into_response())
}

// ============================================================================
// ACCOUNT (ЛК) PREFERENCES: POST /account/notifications/newsletter
// ============================================================================

#[derive(Deserialize)]
pub struct AccountNewsletterForm {
    #[serde(default)]
    topic_digest_blog: Option<String>,
    #[serde(default)]
    topic_site_news: Option<String>,
    #[serde(default)]
    topic_exchange_demand: Option<String>,
    #[serde(default)]
    cadence: Option<String>,
    #[serde(default)]
    unsubscribe_all: Option<String>,
    #[serde(default)]
    return_to: Option<String>,
}

pub async fn save_account_prefs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AccountNewsletterForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let Some(email) = user.email.as_deref().and_then(mail::email_address) else {
        return Err(AppError::BadRequest(
            "Сначала добавьте и подтвердите e-mail в профиле.".into(),
        ));
    };

    let unsub = form.unsubscribe_all.is_some();
    let d = !unsub && form.topic_digest_blog.is_some();
    let n = !unsub && form.topic_site_news.is_some();
    let ex = !unsub && user.is_seller && form.topic_exchange_demand.is_some();
    let cadence = newsletter::valid_cadence(form.cadence.as_deref());
    let next_status = if !d && !n && !ex {
        "unsubscribed"
    } else if user.email_verified {
        "active"
    } else {
        "pending"
    };
    let surface = if form.return_to.as_deref() == Some("/seller/notifications") {
        "seller_prefs"
    } else {
        "account_prefs"
    };

    sqlx::query(
        "INSERT INTO newsletter_subscriptions
            (user_id, email, status, topic_digest_blog, topic_site_news, topic_exchange_demand,
             cadence, source_surface, consent_version, consent_given_at,
             confirmed_at, unsubscribed_at, last_engaged_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(),
                 CASE WHEN $3 = 'active' THEN now() ELSE NULL END,
                 CASE WHEN $3 = 'unsubscribed' THEN now() ELSE NULL END,
                 now(), now())
         ON CONFLICT (email) DO UPDATE
           SET user_id = $1,
               status = CASE WHEN newsletter_subscriptions.status = 'complained' THEN 'complained' ELSE excluded.status END,
               topic_digest_blog = excluded.topic_digest_blog,
               topic_site_news = excluded.topic_site_news,
               topic_exchange_demand = excluded.topic_exchange_demand,
               cadence = excluded.cadence,
               confirmed_at = CASE WHEN excluded.status = 'active' THEN coalesce(newsletter_subscriptions.confirmed_at, now()) ELSE newsletter_subscriptions.confirmed_at END,
               unsubscribed_at = CASE WHEN excluded.status = 'unsubscribed' THEN now() ELSE NULL END,
               last_engaged_at = now(),
               updated_at = now()",
    )
    .bind(user.id)
    .bind(&email)
    .bind(next_status)
    .bind(d)
    .bind(n)
    .bind(ex)
    .bind(cadence)
    .bind(surface)
    .bind(CONSENT_VERSION)
    .execute(&state.db)
    .await?;

    state.cache.invalidate_newsletter();

    if is_htmx(&headers) {
        let msg = if next_status == "unsubscribed" {
            "Вы отписаны от новостных рассылок и блога. Чеки 54-ФЗ и сервисные письма продолжат приходить."
        } else {
            "Настройки почтового дайджеста и новостей площадки сохранены."
        };
        let mut res = (
            StatusCode::OK,
            format!(
                "<div class=\"rounded-xl border border-emerald-200 bg-emerald-50 px-3.5 py-2.5 text-xs font-medium text-emerald-900\" role=\"status\">{msg}</div>"
            ),
        )
            .into_response();
        res.headers_mut().insert(
            "content-type",
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        return Ok(visitor::no_store(res).into_response());
    }

    let back = match form.return_to.as_deref() {
        Some("/seller/notifications") => "/seller/notifications?notice=prefs_saved#newsletter-prefs",
        _ => "/account/notifications?notice=prefs_saved#newsletter-prefs",
    };
    Ok(Redirect::to(back).into_response())
}

// ============================================================================
// ADMIN CONSOLE (/admin/newsletter) + AXUM SSE + HTMX 4 <hx-partial>
// ============================================================================

async fn load_admin_live_data(
    state: &AppState,
) -> Result<
    (
        NewsletterSettings,
        AdminNewsletterStatsView,
        Vec<AdminNewsletterIssueRow>,
        Vec<AdminNewsletterSubscriberRow>,
        Vec<AdminNewsletterSurfaceRow>,
    ),
    AppError,
> {
    let settings_fut = newsletter::load_settings_cached(state);
    let stats_fut = newsletter::load_stats_cached(state);

    let issues_fut = sqlx::query_as::<
        _,
        (
            Uuid,
            String,
            String,
            String,
            String,
            String,
            Value,
            i32,
            i32,
            i32,
            i32,
            String,
            String,
        ),
    >(
        "SELECT id, kind, status, subject, preheader, intro_md, items_json,
                target_count, sent_count, failed_count, skipped_count,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                coalesce(to_char(completed_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '')
         FROM newsletter_issues
         ORDER BY created_at DESC
         LIMIT 25",
    )
    .fetch_all(&state.db);

    let subs_fut = sqlx::query_as::<
        _,
        (
            Uuid,
            String,
            String,
            bool,
            bool,
            bool,
            String,
            String,
            bool,
            String,
            String,
        ),
    >(
        "SELECT id, email, status, topic_digest_blog, topic_site_news, topic_exchange_demand,
                cadence, source_surface, user_id IS NOT NULL,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                coalesce(to_char(last_sent_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '—')
         FROM newsletter_subscriptions
         ORDER BY updated_at DESC
         LIMIT 40",
    )
    .fetch_all(&state.db);

    let surfaces_fut = sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT source_surface,
                count(*) AS total,
                count(*) FILTER (WHERE status = 'active') AS active
         FROM newsletter_subscriptions
         GROUP BY source_surface
         ORDER BY active DESC, total DESC
         LIMIT 12",
    )
    .fetch_all(&state.db);

    let (settings, stats_raw, issue_rows, sub_rows, surface_rows) =
        tokio::try_join!(
            settings_fut, stats_fut,
            async { issues_fut.await.map_err(AppError::from) },
            async { subs_fut.await.map_err(AppError::from) },
            async { surfaces_fut.await.map_err(AppError::from) }
        )?;

    let stats = AdminNewsletterStatsView {
        active_total: stats_raw.active_total,
        active_digest: stats_raw.active_digest,
        active_news: stats_raw.active_news,
        active_demand: stats_raw.active_demand,
        pending_confirm: stats_raw.pending_confirm,
        paused_total: stats_raw.paused_total,
        unsubscribed_total: stats_raw.unsubscribed_total,
        bounced_total: stats_raw.bounced_total,
        new_7d: stats_raw.new_7d,
        sent_30d: stats_raw.sent_30d,
        utm_visits_30d: stats_raw.utm_visits_30d,
        active_sending_issues: stats_raw.active_sending_issues,
    };

    let issues = issue_rows
        .into_iter()
        .map(
            |(
                id,
                kind,
                status,
                subject,
                preheader,
                intro_md,
                items_json,
                target_count,
                sent_count,
                failed_count,
                skipped_count,
                created_at,
                completed_at,
            )| {
                let parsed_items: Vec<DigestItem> =
                    serde_json::from_value(items_json).unwrap_or_default();
                let processed = sent_count + failed_count + skipped_count;
                let progress_pct = if target_count > 0 {
                    ((processed as i64 * 100) / target_count as i64).clamp(0, 100) as i32
                } else if status == "sent" {
                    100
                } else {
                    0
                };
                let preview_items = parsed_items
                    .iter()
                    .map(|it| AdminNewsletterPreviewItem {
                        kind_label: if it.kind == "news" {
                            "Новость".to_owned()
                        } else {
                            "Блог".to_owned()
                        },
                        title: it.title.clone(),
                        excerpt: it.excerpt.clone(),
                        path: it.path.clone(),
                        date: it.date.clone(),
                    })
                    .collect::<Vec<_>>();
                AdminNewsletterIssueRow {
                    id: id.to_string(),
                    kind_label: issue_kind_label(&kind).to_owned(),
                    kind,
                    status_label: issue_status_label(&status).to_owned(),
                    status,
                    subject,
                    preheader,
                    intro_md,
                    items_count: preview_items.len(),
                    target_count,
                    sent_count,
                    failed_count,
                    skipped_count,
                    progress_pct,
                    created_at,
                    completed_at,
                    preview_items,
                }
            },
        )
        .collect();

    let subscribers = sub_rows
        .into_iter()
        .map(
            |(id, email, status, d, n, ex, cadence, source_surface, has_account, created_at, last_sent_at)| {
                let mut topics = Vec::with_capacity(3);
                if d {
                    topics.push("Блог");
                }
                if n {
                    topics.push("Новости");
                }
                if ex {
                    topics.push("Биржа");
                }
                AdminNewsletterSubscriberRow {
                    id: id.to_string(),
                    email,
                    status_label: sub_status_label(&status).to_owned(),
                    status,
                    topics_label: if topics.is_empty() {
                        "—".to_owned()
                    } else {
                        topics.join(" · ")
                    },
                    cadence_label: if cadence == "instant" {
                        "Сразу".to_owned()
                    } else {
                        "Раз в неделю".to_owned()
                    },
                    source_surface: surface_label(&source_surface).to_owned(),
                    has_account,
                    created_at,
                    last_sent_at,
                }
            },
        )
        .collect();

    let surfaces = surface_rows
        .into_iter()
        .map(|(surface, total, active)| AdminNewsletterSurfaceRow {
            label: surface_label(&surface).to_owned(),
            surface,
            total,
            active,
        })
        .collect();

    Ok((settings, stats, issues, subscribers, surfaces))
}

#[derive(Deserialize)]
pub struct AdminNewsletterQuery {
    #[serde(default)]
    partial: Option<String>,
    #[serde(default)]
    flash: Option<String>,
}

pub async fn admin_desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<AdminNewsletterQuery>,
) -> Result<Response, AppError> {
    let (settings, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
    let flash = q.flash.unwrap_or_default();

    if q.partial.as_deref() == Some("live") {
        return Ok(visitor::no_store(HtmlTemplate(
            AdminNewsletterLivePartialTemplate {
                stats,
                issues,
                subscribers,
                surfaces,
                flash,
            },
        ))
        .into_response());
    }

    Ok(visitor::no_store(HtmlTemplate(AdminNewsletterTemplate {
        lang,
        settings: AdminNewsletterSettingsView {
            enabled: settings.enabled,
            auto_weekly_digest: settings.auto_weekly_digest,
            digest_weekday: settings.digest_weekday,
            digest_hour_msk: settings.digest_hour_msk,
            batch_size: settings.batch_size,
            max_per_minute: settings.max_per_minute,
            inactive_pause_days: settings.inactive_pause_days,
            include_graph_modules: settings.include_graph_modules,
            sender_name: settings.sender_name,
            reply_to_email: settings.reply_to_email,
            telegram_channel_url: settings.telegram_channel_url,
            max_channel_url: settings.max_channel_url,
        },
        stats,
        issues,
        subscribers,
        surfaces,
        flash,
    }))
    .into_response())
}

fn admin_live_htmx_response(
    stats: AdminNewsletterStatsView,
    issues: Vec<AdminNewsletterIssueRow>,
    subscribers: Vec<AdminNewsletterSubscriberRow>,
    surfaces: Vec<AdminNewsletterSurfaceRow>,
    flash: &str,
) -> Response {
    let mut res = visitor::no_store(HtmlTemplate(AdminNewsletterLivePartialTemplate {
        stats,
        issues,
        subscribers,
        surfaces,
        flash: flash.to_owned(),
    }))
    .into_response();
    if let Ok(hv) = HeaderValue::from_str(&json!({"newsletterToast": flash}).to_string()) {
        res.headers_mut().insert("hx-trigger", hv);
    }
    res
}

pub async fn admin_stream(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let rx = state.chat_hub.subscribe_newsletter_admin();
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
                            .unwrap_or_else(|_| r#"{"type":"updated"}"#.to_owned());
                        let ev = Ok::<Event, Infallible>(
                            Event::default().event("newsletter").data(data),
                        );
                        return Some((ev, (rx, permit, true)));
                    }
                    Err(RecvError::Lagged(_)) => {
                        let ev = Ok::<Event, Infallible>(
                            Event::default().event("newsletter").data(r#"{"type":"sync"}"#),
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

#[derive(Deserialize)]
pub struct AdminSettingsForm {
    #[serde(default)]
    enabled: Option<String>,
    #[serde(default)]
    auto_weekly_digest: Option<String>,
    digest_weekday: Option<i16>,
    digest_hour_msk: Option<i16>,
    batch_size: Option<i32>,
    max_per_minute: Option<i32>,
    inactive_pause_days: Option<i32>,
    #[serde(default)]
    include_graph_modules: Option<String>,
    #[serde(default)]
    sender_name: String,
    #[serde(default)]
    reply_to_email: String,
    #[serde(default)]
    telegram_channel_url: String,
    #[serde(default)]
    max_channel_url: String,
}

pub async fn admin_save_settings(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminSettingsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }

    let sender_name: String = form.sender_name.trim().chars().take(96).collect();
    if sender_name.chars().count() < 2 {
        return Err(AppError::BadRequest(
            "Укажите имя отправителя (от 2 до 96 символов).".into(),
        ));
    }
    let reply_to = form.reply_to_email.trim().to_owned();
    if !reply_to.is_empty() && mail::email_address(&reply_to).is_none() {
        return Err(AppError::BadRequest(
            "Некорректный адрес Reply-To.".into(),
        ));
    }
    let clean_https = |raw: &str| -> Result<String, AppError> {
        let t = raw.trim();
        if t.is_empty() {
            return Ok(String::new());
        }
        if t.starts_with("https://") && t.len() <= 240 {
            Ok(t.to_owned())
        } else {
            Err(AppError::BadRequest(
                "Ссылка на канал должна начинаться с https://".into(),
            ))
        }
    };
    let tg_url = clean_https(&form.telegram_channel_url)?;
    let max_url = clean_https(&form.max_channel_url)?;

    sqlx::query(
        "UPDATE newsletter_settings
         SET enabled = $1,
             auto_weekly_digest = $2,
             digest_weekday = $3,
             digest_hour_msk = $4,
             batch_size = $5,
             max_per_minute = $6,
             inactive_pause_days = $7,
             include_graph_modules = $8,
             sender_name = $9,
             reply_to_email = $10,
             telegram_channel_url = $11,
             max_channel_url = $12,
             updated_by = $13,
             updated_at = now()
         WHERE id = 1",
    )
    .bind(form.enabled.is_some())
    .bind(form.auto_weekly_digest.is_some())
    .bind(form.digest_weekday.unwrap_or(5).clamp(1, 7))
    .bind(form.digest_hour_msk.unwrap_or(10).clamp(0, 23))
    .bind(form.batch_size.unwrap_or(40).clamp(1, 500))
    .bind(form.max_per_minute.unwrap_or(60).clamp(1, 1000))
    .bind(form.inactive_pause_days.unwrap_or(90).clamp(14, 365))
    .bind(form.include_graph_modules.is_some())
    .bind(&sender_name)
    .bind(&reply_to)
    .bind(&tg_url)
    .bind(&max_url)
    .bind(admin.user_id)
    .execute(&state.db)
    .await?;

    state.cache.invalidate_newsletter();
    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            "Настройки рассылки и расписания сохранены.",
        ));
    }
    Ok(Redirect::to("/admin/newsletter?flash=saved").into_response())
}

#[derive(Deserialize)]
pub struct AdminComposeForm {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    days_back: Option<i32>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    preheader: Option<String>,
    #[serde(default)]
    intro_md: Option<String>,
}

pub async fn admin_compose(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AdminComposeForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let kind = newsletter::valid_issue_kind(form.kind.as_deref());
    let _issue_id = newsletter::compose_issue_from_recent(
        &state,
        kind,
        form.days_back.unwrap_or(7),
        form.subject.as_deref(),
        form.preheader.as_deref(),
        form.intro_md.as_deref(),
        None,
        Some(admin.user_id),
    )
    .await?;

    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            "Черновик выпуска собран из свежих статей блога и новостей площадки.",
        ));
    }
    Ok(Redirect::to("/admin/newsletter?flash=composed").into_response())
}

pub async fn admin_test_issue(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(issue_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let admin_email: Option<String> = sqlx::query_scalar(
        "SELECT email FROM users WHERE id = $1 AND email IS NOT NULL",
    )
    .bind(admin.user_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(to_email) = admin_email.as_deref().and_then(mail::email_address) else {
        return Err(AppError::BadRequest(
            "У текущего администратора не указан e-mail для тестовой отправки.".into(),
        ));
    };

    let settings = newsletter::load_settings_cached(&state).await?;
    let row: Option<(String, String, String, Value, Value, String)> = sqlx::query_as(
        "SELECT subject, preheader, intro_md, items_json, fallback_modules_json, utm_campaign
         FROM newsletter_issues
         WHERE id = $1",
    )
    .bind(issue_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((subject, preheader, intro_md, items_json, fallback_mods, utm_campaign)) = row else {
        return Err(AppError::NotFound);
    };

    let items: Vec<DigestItem> = serde_json::from_value(items_json).unwrap_or_default();
    let mods_val: Value = if settings.include_graph_modules {
        sqlx::query_scalar("SELECT newsletter_recommend_modules($1, 2)")
            .bind(admin.user_id)
            .fetch_one(&state.db)
            .await
            .unwrap_or(fallback_mods)
    } else {
        fallback_mods
    };
    let mods: Vec<RecommendedModule> = serde_json::from_value(mods_val).unwrap_or_default();

    let test_subject = format!("[ТЕСТ] {subject}");
    let (plain, html) = newsletter::render_issue_email(
        &state.config.primary_origin,
        &test_subject,
        &preheader,
        &intro_md,
        &items,
        &mods,
        &utm_campaign,
        Uuid::nil(),
        &settings.telegram_channel_url,
    );

    mail::send_newsletter_issue_email(
        &state.config.primary_origin,
        &to_email,
        &test_subject,
        plain,
        html,
        issue_id,
        Uuid::nil(),
        &settings.sender_name,
        &settings.reply_to_email,
    )
    .await
    .map_err(|e| AppError::BadRequest(format!("Не удалось отправить тест: {e}")))?;

    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            &format!("Тестовое письмо отправлено на {}.", mask_email(&to_email)),
        ));
    }
    Ok(Redirect::to("/admin/newsletter?flash=tested").into_response())
}

pub async fn admin_send_issue(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(issue_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let queued = newsletter::enqueue_issue_deliveries(&state, issue_id).await?;

    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            &format!("Выпуск поставлен в очередь отправки ({queued} получателей). Прогресс обновляется в реальном времени."),
        ));
    }
    Ok(Redirect::to("/admin/newsletter?flash=sending").into_response())
}

pub async fn admin_cancel_issue(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(issue_id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    sqlx::query(
        "UPDATE newsletter_issues
         SET status = 'cancelled', updated_at = now()
         WHERE id = $1 AND status IN ('draft', 'scheduled', 'sending')",
    )
    .bind(issue_id)
    .execute(&state.db)
    .await?;
    sqlx::query(
        "UPDATE newsletter_deliveries
         SET status = 'skipped', lease_until = NULL
         WHERE issue_id = $1 AND status IN ('queued', 'failed')",
    )
    .bind(issue_id)
    .execute(&state.db)
    .await?;

    state.cache.invalidate_newsletter();
    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            "Выпуск отменён, неотправленные письма сняты с очереди.",
        ));
    }
    Ok(Redirect::to("/admin/newsletter?flash=cancelled").into_response())
}

#[derive(Deserialize)]
pub struct AdminSubStatusForm {
    status: String,
}

pub async fn admin_subscriber_status(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(sub_id): Path<Uuid>,
    Form(form): Form<AdminSubStatusForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let next = match form.status.as_str() {
        "active" => "active",
        "paused" => "paused",
        "unsubscribed" => "unsubscribed",
        _ => return Err(AppError::BadRequest("Недопустимый статус подписчика.".into())),
    };
    sqlx::query(
        "UPDATE newsletter_subscriptions
         SET status = $2,
             confirmed_at = CASE WHEN $2 = 'active' THEN coalesce(confirmed_at, now()) ELSE confirmed_at END,
             unsubscribed_at = CASE WHEN $2 = 'unsubscribed' THEN now() ELSE NULL END,
             updated_at = now()
         WHERE id = $1 AND status <> 'complained'",
    )
    .bind(sub_id)
    .bind(next)
    .execute(&state.db)
    .await?;

    state.cache.invalidate_newsletter();
    if is_htmx(&headers) {
        let (_, stats, issues, subscribers, surfaces) = load_admin_live_data(&state).await?;
        return Ok(admin_live_htmx_response(
            stats,
            issues,
            subscribers,
            surfaces,
            "Статус подписчика обновлён.",
        ));
    }
    Ok(Redirect::to("/admin/newsletter").into_response())
}
