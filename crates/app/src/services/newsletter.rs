use std::{fmt::Write as _, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, postgres::PgListener};
use url::Url;
use uuid::Uuid;

use crate::{
    error::AppError,
    services::{chat_hub::NewsletterEvent, mail},
    state::AppState,
};

pub const NEWSLETTER_LIVE_CHANNEL: &str = "miro_newsletter_live";
pub const CONSENT_VERSION: &str = "2026-12-v1";

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct NewsletterSettings {
    pub enabled: bool,
    pub auto_weekly_digest: bool,
    pub digest_weekday: i16,
    pub digest_hour_msk: i16,
    pub batch_size: i32,
    pub max_per_minute: i32,
    pub inactive_pause_days: i32,
    pub include_graph_modules: bool,
    pub sender_name: String,
    pub reply_to_email: String,
    pub telegram_channel_url: String,
    pub max_channel_url: String,
}

impl Default for NewsletterSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_weekly_digest: true,
            digest_weekday: 5,
            digest_hour_msk: 10,
            batch_size: 40,
            max_per_minute: 60,
            inactive_pause_days: 90,
            include_graph_modules: true,
            sender_name: "Мир OpenCart · Дайджест".to_owned(),
            reply_to_email: String::new(),
            telegram_channel_url: "https://t.me/miropencart".to_owned(),
            max_channel_url: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct NewsletterStats {
    pub active_total: i64,
    pub active_digest: i64,
    pub active_news: i64,
    pub active_demand: i64,
    pub pending_confirm: i64,
    pub paused_total: i64,
    pub unsubscribed_total: i64,
    pub bounced_total: i64,
    pub new_7d: i64,
    pub sent_30d: i64,
    pub utm_visits_30d: i64,
    pub active_sending_issues: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DigestItem {
    pub kind: String, // "blog" | "news"
    pub title: String,
    pub excerpt: String,
    pub path: String,
    pub date: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecommendedModule {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub is_free: bool,
    pub price_kopecks: i64,
    pub reason: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct UserNewsletterState {
    pub id: Uuid,
    pub email: String,
    pub status: String,
    pub topic_digest_blog: bool,
    pub topic_site_news: bool,
    pub topic_exchange_demand: bool,
    pub cadence: String,
    pub unsubscribe_token: Uuid,
    pub confirmed_at: Option<String>,
}

pub fn valid_source_surface(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("blog_article") {
        "blog_article" => "blog_article",
        "inline_guide" => "inline_guide",
        "blog_index" => "blog_index",
        "news_index" => "news_index",
        "footer" => "footer",
        "account_prefs" => "account_prefs",
        "seller_prefs" => "seller_prefs",
        "register" => "register",
        "checkout_done" => "checkout_done",
        "admin_manual" => "admin_manual",
        _ => "blog_article",
    }
}

pub fn valid_cadence(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("weekly") {
        "instant" => "instant",
        _ => "weekly",
    }
}

pub fn valid_issue_kind(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("weekly_digest") {
        "site_news" => "site_news",
        "exchange_demand" => "exchange_demand",
        "custom" => "custom",
        _ => "weekly_digest",
    }
}

/// Moka L1 cached runtime settings (O(1) invalidation via `newsletter_epoch`).
pub async fn load_settings_cached(state: &AppState) -> Result<NewsletterSettings, AppError> {
    let key = format!("newsletter:settings:{}", state.cache.newsletter_epoch());
    let db = state.db.clone();
    let arc = state
        .cache
        .get_or_load::<NewsletterSettings, _, _>(
            key,
            |_| 512,
            move || async move {
                let row = sqlx::query_as::<_, NewsletterSettings>(
                    "SELECT enabled, auto_weekly_digest, digest_weekday, digest_hour_msk,
                            batch_size, max_per_minute, inactive_pause_days, include_graph_modules,
                            sender_name, reply_to_email, telegram_channel_url, max_channel_url
                     FROM newsletter_settings
                     WHERE id = 1",
                )
                .fetch_optional(&db)
                .await?;
                Ok(row.unwrap_or_default())
            },
        )
        .await?;
    Ok((*arc).clone())
}

/// Moka L1 cached KPI metrics for `/admin/newsletter` (single aggregated SQL query + UTM visits).
pub async fn load_stats_cached(state: &AppState) -> Result<NewsletterStats, AppError> {
    let key = format!("newsletter:stats:{}", state.cache.newsletter_epoch());
    let db = state.db.clone();
    let arc = state
        .cache
        .get_or_load::<NewsletterStats, _, _>(
            key,
            |_| 256,
            move || async move {
                let stats = sqlx::query_as::<_, NewsletterStats>(
                    "SELECT
                        count(*) FILTER (WHERE status = 'active') AS active_total,
                        count(*) FILTER (WHERE status = 'active' AND topic_digest_blog) AS active_digest,
                        count(*) FILTER (WHERE status = 'active' AND topic_site_news) AS active_news,
                        count(*) FILTER (WHERE status = 'active' AND topic_exchange_demand) AS active_demand,
                        count(*) FILTER (WHERE status = 'pending') AS pending_confirm,
                        count(*) FILTER (WHERE status = 'paused') AS paused_total,
                        count(*) FILTER (WHERE status = 'unsubscribed') AS unsubscribed_total,
                        count(*) FILTER (WHERE status IN ('bounced', 'complained')) AS bounced_total,
                        count(*) FILTER (WHERE status = 'active' AND coalesce(confirmed_at, created_at) >= now() - interval '7 days') AS new_7d,
                        (SELECT count(*) FROM newsletter_deliveries
                         WHERE status = 'sent' AND sent_at >= now() - interval '30 days') AS sent_30d,
                        (SELECT count(*) FROM promotion_visitors
                         WHERE utm_source = 'miro_newsletter'
                           AND revoked_at IS NULL
                           AND choice_at >= now() - interval '30 days') AS utm_visits_30d,
                        (SELECT count(*) FROM newsletter_issues
                         WHERE status = 'sending') AS active_sending_issues
                     FROM newsletter_subscriptions",
                )
                .fetch_one(&db)
                .await?;
                Ok(stats)
            },
        )
        .await?;
    Ok((*arc).clone())
}

pub async fn load_user_state(
    db: &PgPool,
    user_id: Uuid,
) -> Result<Option<UserNewsletterState>, AppError> {
    let row = sqlx::query_as::<_, UserNewsletterState>(
        "SELECT id, email, status, topic_digest_blog, topic_site_news, topic_exchange_demand,
                cadence, unsubscribe_token,
                to_char(confirmed_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS confirmed_at
         FROM newsletter_subscriptions
         WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(row)
}

/// Auto-composes a draft issue from the last `days_back` days of published blog articles,
/// site news, and top catalog fallback modules using `tokio::try_join!`.
pub async fn compose_issue_from_recent(
    state: &AppState,
    kind: &str,
    days_back: i32,
    custom_subject: Option<&str>,
    custom_preheader: Option<&str>,
    custom_intro: Option<&str>,
    iso_week_key: Option<&str>,
    created_by: Option<Uuid>,
) -> Result<Uuid, AppError> {
    let days = days_back.clamp(1, 30);
    let blog_fut = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT b.slug, t.title, t.excerpt,
                to_char(b.published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM blog_posts b
         JOIN blog_post_translations t ON t.post_id = b.id AND t.lang = 'ru'
         WHERE b.is_published
           AND b.published_at <= now()
           AND b.published_at >= now() - make_interval(days => $1)
         ORDER BY b.published_at DESC
         LIMIT 5",
    )
    .bind(days)
    .fetch_all(&state.db);

    let news_fut = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT slug, title, excerpt,
                to_char(published_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM site_news
         WHERE published_at IS NOT NULL
           AND published_at <= now()
           AND published_at >= now() - make_interval(days => $1)
         ORDER BY published_at DESC
         LIMIT 4",
    )
    .bind(days)
    .fetch_all(&state.db);

    let mods_fut = sqlx::query_scalar::<_, Value>(
        "SELECT newsletter_recommend_modules(NULL::uuid, 2)",
    )
    .fetch_one(&state.db);

    let (blog_rows, news_rows, fallback_mods) = tokio::try_join!(blog_fut, news_fut, mods_fut)?;

    let mut items: Vec<DigestItem> = Vec::with_capacity(blog_rows.len() + news_rows.len());
    if kind != "weekly_digest" || !news_rows.is_empty() {
        for (slug, title, excerpt, date) in news_rows {
            items.push(DigestItem {
                kind: "news".to_owned(),
                title,
                excerpt,
                path: format!("/news/{slug}"),
                date,
            });
        }
    }
    if kind != "site_news" {
        for (slug, title, excerpt, date) in blog_rows {
            items.push(DigestItem {
                kind: "blog".to_owned(),
                title,
                excerpt,
                path: format!("/blog/{slug}"),
                date,
            });
        }
    }

    let default_subject = match kind {
        "site_news" => items
            .first()
            .map(|it| format!("Новости Мир OpenCart: {}", it.title))
            .unwrap_or_else(|| "Новости и обновления площадки Мир OpenCart".to_owned()),
        "exchange_demand" => "Свежие задачи Биржи и спрос на модули · Мир OpenCart".to_owned(),
        _ => items
            .iter()
            .find(|it| it.kind == "blog")
            .or_else(|| items.first())
            .map(|it| format!("Дайджест OpenCart недели: {}", it.title))
            .unwrap_or_else(|| "Еженедельный дайджест e-commerce и OpenCart".to_owned()),
    };
    let subject: String = custom_subject
        .map(str::trim)
        .filter(|s| s.chars().count() >= 3)
        .map(str::to_owned)
        .unwrap_or(default_subject)
        .chars()
        .take(180)
        .collect();
    let preheader: String = custom_preheader
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            "Главные статьи блога, новости площадки и проверенные решения для OpenCart и ocStore."
                .to_owned()
        })
        .chars()
        .take(220)
        .collect();
    let intro_md: String = custom_intro
        .map(str::trim)
        .unwrap_or(
            "Собрали главное за неделю: практические материалы по OpenCart и ocStore, свежие обновления площадки и подобранные для вас модули.",
        )
        .chars()
        .take(4000)
        .collect();

    let utm_campaign = format!(
        "nl-{}-{}",
        kind.replace('_', "-"),
        iso_week_key.unwrap_or("manual")
    );
    let items_json = serde_json::to_value(&items).unwrap_or_else(|_| Value::Array(vec![]));

    let issue_id: Uuid = sqlx::query_scalar(
        "INSERT INTO newsletter_issues
            (kind, status, iso_week_key, subject, preheader, intro_md,
             items_json, fallback_modules_json, utm_campaign, created_by)
         VALUES ($1, 'draft', $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id",
    )
    .bind(kind)
    .bind(iso_week_key)
    .bind(&subject)
    .bind(&preheader)
    .bind(&intro_md)
    .bind(items_json)
    .bind(fallback_mods)
    .bind(&utm_campaign)
    .bind(created_by)
    .fetch_one(&state.db)
    .await?;

    state.cache.invalidate_newsletter();
    state
        .chat_hub
        .publish_newsletter_admin(NewsletterEvent::Updated {
            source: "compose".to_owned(),
            entity_id: issue_id.to_string(),
        });
    Ok(issue_id)
}

/// Applies 90-day inactivity hygiene pause and enqueues all matching active subscribers
/// in a single set-based SQL statement using PG19 `newsletter_recommend_modules(user_id, 2)`.
pub async fn enqueue_issue_deliveries(state: &AppState, issue_id: Uuid) -> Result<i64, AppError> {
    let settings = load_settings_cached(state).await?;
    let mut tx = state.db.begin().await?;

    let issue_row: Option<(String, String, Value)> = sqlx::query_as(
        "SELECT kind, status, fallback_modules_json
         FROM newsletter_issues
         WHERE id = $1
         FOR UPDATE",
    )
    .bind(issue_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((kind, status, fallback_modules)) = issue_row else {
        return Err(AppError::NotFound);
    };
    if !matches!(status.as_str(), "draft" | "scheduled") {
        return Err(AppError::BadRequest(
            "Этот выпуск уже запущен, завершён или отменён.".into(),
        ));
    }

    // Hygiene: pause subscribers who have received mail before but had zero engagement for N days
    sqlx::query(
        "UPDATE newsletter_subscriptions
         SET status = 'paused', updated_at = now()
         WHERE status = 'active'
           AND last_sent_at IS NOT NULL
           AND coalesce(last_engaged_at, confirmed_at, created_at) < now() - make_interval(days => $1)
           AND last_sent_at < now() - make_interval(days => greatest(14, $1 / 2))",
    )
    .bind(settings.inactive_pause_days)
    .execute(&mut *tx)
    .await?;

    // Set-based batch enqueue with per-user PG19 graph + store CMS compatibility recommendations
    let queued = sqlx::query(
        "INSERT INTO newsletter_deliveries (issue_id, subscription_id, status, recommended_modules_json)
         SELECT
            $1,
            s.id,
            'queued',
            CASE
                WHEN $3 AND s.user_id IS NOT NULL THEN newsletter_recommend_modules(s.user_id, 2)
                ELSE $4
            END
         FROM newsletter_subscriptions s
         WHERE s.status = 'active'
           AND (
                ($2 = 'weekly_digest' AND s.topic_digest_blog)
             OR ($2 = 'site_news' AND s.topic_site_news)
             OR ($2 = 'exchange_demand' AND s.topic_exchange_demand)
             OR ($2 = 'custom' AND (s.topic_digest_blog OR s.topic_site_news))
           )
         ON CONFLICT (issue_id, subscription_id) DO NOTHING",
    )
    .bind(issue_id)
    .bind(&kind)
    .bind(settings.include_graph_modules)
    .bind(&fallback_modules)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    if queued == 0 {
        sqlx::query(
            "UPDATE newsletter_issues
             SET status = 'sent',
                 target_count = 0,
                 started_at = now(),
                 completed_at = now(),
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(issue_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE newsletter_issues
             SET status = 'sending',
                 target_count = $2,
                 started_at = coalesce(started_at, now()),
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(issue_id)
        .bind(queued as i32)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    state.cache.invalidate_newsletter();
    state
        .chat_hub
        .publish_newsletter_admin(NewsletterEvent::Updated {
            source: "enqueue".to_owned(),
            entity_id: issue_id.to_string(),
        });
    Ok(queued)
}

fn with_utm(origin: &Url, path: &str, utm_campaign: &str) -> String {
    let clean_path = if path.starts_with('/') { path } else { "/" };
    let Ok(mut url) = origin.join(clean_path) else {
        return origin.as_str().to_owned();
    };
    url.query_pairs_mut()
        .append_pair("utm_source", "miro_newsletter")
        .append_pair("utm_medium", "email")
        .append_pair("utm_campaign", if utm_campaign.is_empty() { "digest" } else { utm_campaign });
    url.into()
}

/// Renders both plain-text and responsive inline-styled HTML newsletter bodies
/// with strict HTML escaping, UTM links, personalized graph modules, and 1-click unsubscribe footer.
pub fn render_issue_email(
    origin: &Url,
    subject: &str,
    preheader: &str,
    intro_md: &str,
    items: &[DigestItem],
    modules: &[RecommendedModule],
    utm_campaign: &str,
    unsubscribe_token: Uuid,
    telegram_url: &str,
) -> (String, String) {
    let esc = mail::escape_mail_html;
    let unsub_url = origin
        .join(&format!("/unsubscribe/newsletter/{unsubscribe_token}"))
        .map(String::from)
        .unwrap_or_else(|_| format!("{origin}unsubscribe/newsletter/{unsubscribe_token}"));
    let prefs_url = format!("{unsub_url}#prefs");
    let lk_url = origin
        .join("/account/notifications")
        .map(String::from)
        .unwrap_or_else(|_| format!("{origin}account/notifications"));

    let mut plain = String::with_capacity(2048);
    let _ = writeln!(plain, "{subject}\r\n");
    if !intro_md.trim().is_empty() {
        let _ = writeln!(plain, "{}\r\n", intro_md.trim());
    }
    for it in items {
        let kind_lbl = if it.kind == "news" { "Новости площадки" } else { "Статья блога" };
        let link = with_utm(origin, &it.path, utm_campaign);
        let _ = writeln!(plain, "[{kind_lbl}] {} ({})\r\n{}\r\nЧитать: {link}\r\n", it.title, it.date, it.excerpt);
    }
    if !modules.is_empty() {
        let _ = writeln!(plain, "Подобрано для вашего магазина:");
        for m in modules {
            let link = with_utm(origin, &format!("/module/{}", m.slug), utm_campaign);
            let price = if m.is_free || m.price_kopecks == 0 {
                "Бесплатно".to_owned()
            } else {
                format!("{} ₽", m.price_kopecks / 100)
            };
            let _ = writeln!(plain, "• {} ({price}) — {}\r\n  {}\r\n  {link}\r\n", m.title, m.reason, m.summary);
        }
    }
    let _ = write!(
        plain,
        "---\r\nВы получили это письмо, потому что подписались на новости и дайджест «Мир OpenCart».\r\n\
         Отписаться именно от новостей в 1 клик: {unsub_url}\r\n\
         Настроить темы писем (без входа): {prefs_url}\r\n\
         Управление в личном кабинете: {lk_url}\r\n\
         Чеки 54-ФЗ, заказы и письма безопасности отписка от новостей не затрагивает.\r\n"
    );

    let mut html = String::with_capacity(6144);
    let _ = write!(
        html,
        "<!doctype html><html lang=\"ru\"><body style=\"margin:0;padding:24px 12px;background:#F5F7FA;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;color:#111827\">\
         <div style=\"display:none;max-height:0;overflow:hidden;opacity:0\">{pre}</div>\
         <div style=\"max-width:600px;margin:0 auto;background:#FFFFFF;border:1px solid #E5E7EB;border-radius:16px;overflow:hidden\">\
         <div style=\"padding:24px 28px;border-bottom:1px solid #E5E7EB;background:#F8FAFC\">\
         <p style=\"margin:0 0 6px;font-size:12px;font-weight:700;letter-spacing:.04em;text-transform:uppercase;color:#1D4ED8\">Мир OpenCart · Новости и дайджест</p>\
         <h1 style=\"margin:0;font-size:22px;line-height:1.3;color:#0F172A\">{subj}</h1>\
         </div>\
         <div style=\"padding:24px 28px\">",
        pre = esc(preheader),
        subj = esc(subject),
    );
    if !intro_md.trim().is_empty() {
        let _ = write!(
            html,
            "<p style=\"margin:0 0 20px;font-size:15px;line-height:1.65;color:#334155\">{}</p>",
            esc(intro_md.trim()).replace('\n', "<br>")
        );
    }
    for it in items {
        let link = with_utm(origin, &it.path, utm_campaign);
        let badge = if it.kind == "news" {
            "Новости площадки"
        } else {
            "Блог · e-commerce &amp; OpenCart"
        };
        let _ = write!(
            html,
            "<div style=\"margin:0 0 18px;padding:16px 18px;border:1px solid #E2E8F0;border-radius:12px\">\
             <p style=\"margin:0 0 6px;font-size:11px;font-weight:700;text-transform:uppercase;color:#1D4ED8\">{badge} · {date}</p>\
             <h2 style=\"margin:0 0 8px;font-size:17px;line-height:1.35\"><a href=\"{href}\" style=\"color:#0F172A;text-decoration:none\">{title}</a></h2>\
             <p style=\"margin:0 0 10px;font-size:14px;line-height:1.55;color:#475569\">{excerpt}</p>\
             <a href=\"{href}\" style=\"font-size:13px;font-weight:600;color:#1D4ED8;text-decoration:none\">Читать полностью →</a>\
             </div>",
            date = esc(&it.date),
            href = esc(&link),
            title = esc(&it.title),
            excerpt = esc(&it.excerpt),
        );
    }
    if !modules.is_empty() {
        html.push_str(
            "<div style=\"margin:24px 0 0;padding:18px;background:#F8FAFC;border:1px solid #E2E8F0;border-radius:12px\">\
             <p style=\"margin:0 0 12px;font-size:13px;font-weight:700;color:#0F172A\">Подобрано для вашего магазина на OpenCart</p>",
        );
        for m in modules {
            let link = with_utm(origin, &format!("/module/{}", m.slug), utm_campaign);
            let price = if m.is_free || m.price_kopecks == 0 {
                "Бесплатно".to_owned()
            } else {
                format!("{} ₽", m.price_kopecks / 100)
            };
            let _ = write!(
                html,
                "<div style=\"margin:0 0 12px;padding:12px 14px;background:#FFFFFF;border:1px solid #E2E8F0;border-radius:10px\">\
                 <p style=\"margin:0 0 4px;font-size:11px;color:#059669;font-weight:600\">{reason}</p>\
                 <p style=\"margin:0 0 4px;font-size:15px;font-weight:700\"><a href=\"{href}\" style=\"color:#0F172A;text-decoration:none\">{title}</a> · <span style=\"color:#1D4ED8\">{price}</span></p>\
                 <p style=\"margin:0;font-size:13px;line-height:1.5;color:#475569\">{summary}</p>\
                 </div>",
                reason = esc(&m.reason),
                href = esc(&link),
                title = esc(&m.title),
                price = esc(&price),
                summary = esc(&m.summary),
            );
        }
        html.push_str("</div>");
    }

    let tg_link = if telegram_url.starts_with("https://") {
        format!(
            " · <a href=\"{}\" style=\"color:#475569\">Telegram-канал</a>",
            esc(telegram_url)
        )
    } else {
        String::new()
    };

    let _ = write!(
        html,
        "</div>\
         <div style=\"padding:18px 28px;background:#F8FAFC;border-top:1px solid #E5E7EB;font-size:12px;line-height:1.6;color:#64748B\">\
         <p style=\"margin:0 0 6px\">Вы получили это письмо по подписке на новости и дайджест «Мир OpenCart».</p>\
         <p style=\"margin:0 0 6px\"><a href=\"{unsub}\" style=\"color:#1D4ED8;font-weight:600\">Отписаться от новостей в 1 клик</a> · \
         <a href=\"{prefs}\" style=\"color:#475569\">Настроить темы писем</a> · \
         <a href=\"{lk}\" style=\"color:#475569\">Настройки в ЛК</a>{tg_link}</p>\
         <p style=\"margin:0;color:#94A3B8\">Отписка отключает только новости и блог. Чеки 54-ФЗ, заказы и письма безопасности продолжат приходить.</p>\
         </div></div></body></html>",
        unsub = esc(&unsub_url),
        prefs = esc(&prefs_url),
        lk = esc(&lk_url),
    );

    (plain, html)
}

#[derive(sqlx::FromRow)]
struct ClaimedDelivery {
    delivery_id: Uuid,
    issue_id: Uuid,
    subscription_id: Uuid,
    email: String,
    unsubscribe_token: Uuid,
    sub_status: String,
    subject: String,
    preheader: String,
    intro_md: String,
    items_json: Value,
    recommended_modules_json: Value,
    utm_campaign: String,
    attempts: i16,
}

async fn process_delivery_batch(state: &AppState) -> anyhow::Result<usize> {
    let settings = load_settings_cached(state).await?;
    if !settings.enabled {
        return Ok(0);
    }

    // Reclaim stale leases from crashed workers
    sqlx::query(
        "UPDATE newsletter_deliveries
         SET status = 'failed',
             lease_until = NULL,
             next_retry_at = now() + interval '1 minute'
         WHERE status = 'sending'
           AND lease_until < now()",
    )
    .execute(&state.db)
    .await?;

    let claimed: Vec<ClaimedDelivery> = sqlx::query_as(
        "WITH picked AS (
            SELECT d.id,d.issue_id,d.subscription_id
            FROM newsletter_deliveries d
            JOIN newsletter_issues i ON i.id = d.issue_id
            WHERE d.status IN ('queued', 'failed')
              AND d.attempts < 3
              AND d.next_retry_at <= now()
              AND i.status = 'sending'
            ORDER BY d.next_retry_at ASC, d.id ASC
            LIMIT $1
            FOR UPDATE OF d SKIP LOCKED
         )
         UPDATE newsletter_deliveries d
            SET status = 'sending',
                attempts = d.attempts + 1,
                lease_until = now() + interval '2 minutes'
           FROM picked p
           JOIN newsletter_issues i ON i.id = p.issue_id
           JOIN newsletter_subscriptions s ON s.id = p.subscription_id
          WHERE d.id = p.id
         RETURNING
            d.id AS delivery_id,
            d.issue_id,
            d.subscription_id,
            s.email,
            s.unsubscribe_token,
            s.status AS sub_status,
            i.subject,
            i.preheader,
            i.intro_md,
            i.items_json,
            d.recommended_modules_json,
            i.utm_campaign,
            d.attempts",
    )
    .bind(settings.batch_size.clamp(1, 200))
    .fetch_all(&state.db)
    .await?;

    if claimed.is_empty() {
        return Ok(0);
    }

    let delay_ms = (60_000u64 / (settings.max_per_minute.max(1) as u64)).clamp(50, 5_000);
    let mut touched_issues: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    for row in &claimed {
        touched_issues.insert(row.issue_id);
        if row.sub_status != "active" {
            sqlx::query(
                "UPDATE newsletter_deliveries
                 SET status = 'skipped', lease_until = NULL
                 WHERE id = $1",
            )
            .bind(row.delivery_id)
            .execute(&state.db)
            .await?;
            continue;
        }

        let items: Vec<DigestItem> =
            serde_json::from_value(row.items_json.clone()).unwrap_or_default();
        let mods: Vec<RecommendedModule> =
            serde_json::from_value(row.recommended_modules_json.clone()).unwrap_or_default();
        let (plain, html) = render_issue_email(
            &state.config.primary_origin,
            &row.subject,
            &row.preheader,
            &row.intro_md,
            &items,
            &mods,
            &row.utm_campaign,
            row.unsubscribe_token,
            &settings.telegram_channel_url,
        );

        match mail::send_newsletter_issue_email(
            &state.config.primary_origin,
            &row.email,
            &row.subject,
            plain,
            html,
            row.issue_id,
            row.unsubscribe_token,
            &settings.sender_name,
            &settings.reply_to_email,
        )
        .await
        {
            Ok(()) => {
                sqlx::query(
                    "UPDATE newsletter_deliveries
                     SET status = 'sent', sent_at = now(), lease_until = NULL, last_error = ''
                     WHERE id = $1",
                )
                .bind(row.delivery_id)
                .execute(&state.db)
                .await?;
                sqlx::query(
                    "UPDATE newsletter_subscriptions
                     SET last_sent_at = now(), bounce_count = 0, last_error = '', updated_at = now()
                     WHERE id = $1",
                )
                .bind(row.subscription_id)
                .execute(&state.db)
                .await?;
            }
            Err(err) => {
                let err_text: String = err.to_string().chars().take(480).collect();
                let is_permanent_bounce = err_text.contains("550")
                    || err_text.contains("551")
                    || err_text.contains("553")
                    || err_text.contains("User unknown");
                let final_status = if is_permanent_bounce || row.attempts >= 3 {
                    if is_permanent_bounce { "bounced" } else { "failed" }
                } else {
                    "failed"
                };
                sqlx::query(
                    "UPDATE newsletter_deliveries
                     SET status = $2,
                         lease_until = NULL,
                         next_retry_at = now() + interval '5 minutes',
                         last_error = $3
                     WHERE id = $1",
                )
                .bind(row.delivery_id)
                .bind(final_status)
                .bind(&err_text)
                .execute(&state.db)
                .await?;

                if is_permanent_bounce {
                    sqlx::query(
                        "UPDATE newsletter_subscriptions
                         SET bounce_count = bounce_count + 1,
                             status = CASE WHEN bounce_count + 1 >= 2 THEN 'bounced' ELSE status END,
                             last_error = $2,
                             updated_at = now()
                         WHERE id = $1",
                    )
                    .bind(row.subscription_id)
                    .bind(&err_text)
                    .execute(&state.db)
                    .await?;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }

    // Recompute exact counters & finalize completed issues atomically
    for issue_id in touched_issues {
        sqlx::query(
            "WITH stats AS (
                SELECT
                    count(*) FILTER (WHERE status = 'sent')::int AS sent_c,
                    count(*) FILTER (WHERE status IN ('failed', 'bounced') AND (status = 'bounced' OR attempts >= 3))::int AS failed_c,
                    count(*) FILTER (WHERE status = 'skipped')::int AS skipped_c,
                    count(*) FILTER (WHERE status IN ('queued', 'sending') OR (status = 'failed' AND attempts < 3))::int AS pending_c
                FROM newsletter_deliveries
                WHERE issue_id = $1
             )
             UPDATE newsletter_issues i
                SET sent_count = s.sent_c,
                    failed_count = s.failed_c,
                    skipped_count = s.skipped_c,
                    status = CASE WHEN s.pending_c = 0 AND i.status = 'sending' THEN 'sent' ELSE i.status END,
                    completed_at = CASE WHEN s.pending_c = 0 AND i.status = 'sending' THEN now() ELSE i.completed_at END,
                    updated_at = now()
               FROM stats s
              WHERE i.id = $1",
        )
        .bind(issue_id)
        .execute(&state.db)
        .await?;
    }

    state.cache.invalidate_newsletter();
    Ok(claimed.len())
}

async fn maybe_run_auto_weekly_digest(state: &AppState) -> anyhow::Result<()> {
    let settings = load_settings_cached(state).await?;
    if !settings.enabled || !settings.auto_weekly_digest {
        return Ok(());
    }
    let due_week: Option<String> = sqlx::query_scalar(
        "SELECT to_char(now() AT TIME ZONE 'Europe/Moscow', 'IYYY-\"W\"IW')
         WHERE extract(isodow FROM now() AT TIME ZONE 'Europe/Moscow')::smallint = $1
           AND extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::smallint >= $2
           AND NOT EXISTS (
               SELECT 1
               FROM newsletter_issues
               WHERE kind = 'weekly_digest'
                 AND iso_week_key = to_char(now() AT TIME ZONE 'Europe/Moscow', 'IYYY-\"W\"IW')
                 AND status <> 'cancelled'
           )",
    )
    .bind(settings.digest_weekday)
    .bind(settings.digest_hour_msk)
    .fetch_optional(&state.db)
    .await?;

    let Some(week_key) = due_week else {
        return Ok(());
    };
    let has_content: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM blog_posts WHERE is_published AND published_at >= now() - interval '7 days'
         ) OR EXISTS(
            SELECT 1 FROM site_news WHERE published_at IS NOT NULL AND published_at >= now() - interval '7 days'
         )",
    )
    .fetch_one(&state.db)
    .await?;
    if !has_content {
        return Ok(());
    }

    if let Ok(issue_id) = compose_issue_from_recent(
        state,
        "weekly_digest",
        7,
        None,
        None,
        None,
        Some(&week_key),
        None,
    )
    .await
    {
        let _ = enqueue_issue_deliveries(state, issue_id).await;
    }
    Ok(())
}

/// Background worker spawned in `main.rs` on the isolated `worker_state` pool.
pub async fn worker(state: AppState) {
    let mut tick: u64 = 0;
    loop {
        if tick % 12 == 0 {
            if let Err(err) = maybe_run_auto_weekly_digest(&state).await {
                tracing::warn!(%err, "newsletter auto_weekly_digest check failed");
            }
        }
        match process_delivery_batch(&state).await {
            Ok(processed) if processed > 0 => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(_) => {
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
            Err(err) => {
                tracing::warn!(%err, "newsletter delivery batch failed");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        tick = tick.wrapping_add(1);
    }
}

/// Dedicated PostgreSQL LISTEN/NOTIFY listener bridging `miro_newsletter_live` -> `ChatHub` SSE.
pub async fn live_listener(state: AppState) {
    loop {
        if let Ok(mut listener) = PgListener::connect(&state.config.database_url).await
            && listener.listen(NEWSLETTER_LIVE_CHANNEL).await.is_ok()
        {
            while let Ok(Some(notif)) = listener.try_recv().await {
                let payload = notif.payload();
                let parsed: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
                let source = parsed
                    .get("table")
                    .and_then(Value::as_str)
                    .unwrap_or("newsletter")
                    .to_owned();
                let entity_id = parsed
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                state.cache.invalidate_newsletter();
                state
                    .chat_hub
                    .publish_newsletter_admin(NewsletterEvent::Updated { source, entity_id });
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_digest_escapes_html_and_includes_one_click_unsubscribe() {
        let origin = Url::parse("https://miropencart.ru").expect("valid test origin");
        let token = Uuid::nil();
        let items = vec![DigestItem {
            kind: "blog".into(),
            title: "OpenCart 4.1 & <script>alert(1)</script>".into(),
            excerpt: "Практический разбор 54-ФЗ".into(),
            path: "/blog/oc41-guide".into(),
            date: "25.12.2026".into(),
        }];
        let mods = vec![RecommendedModule {
            slug: "turbo-cache".into(),
            title: "ТурбоКэш Pro".into(),
            summary: "Ускорение витрины".into(),
            is_free: false,
            price_kopecks: 349_000,
            reason: "Проверено для вашего ocStore 3.0".into(),
        }];
        let (plain, html) = render_issue_email(
            &origin,
            "Дайджест OpenCart",
            "Прехедер",
            "Привет <авторам>",
            &items,
            &mods,
            "nl-weekly-2026-W52",
            token,
            "https://t.me/miropencart",
        );
        assert!(plain.contains("/unsubscribe/newsletter/00000000-0000-0000-0000-000000000000"));
        assert!(plain.contains("utm_source=miro_newsletter"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("Отписаться от новостей в 1 клик"));
        assert!(html.contains("Проверено для вашего ocStore 3.0"));
        assert!(html.contains("3490 ₽"));
    }

    #[test]
    fn surface_and_cadence_validators_whitelist_values() {
        assert_eq!(valid_source_surface(Some("footer")), "footer");
        assert_eq!(valid_source_surface(Some("evil_xss")), "blog_article");
        assert_eq!(valid_cadence(Some("instant")), "instant");
        assert_eq!(valid_cadence(Some("hourly")), "weekly");
    }
}
