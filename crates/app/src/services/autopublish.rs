use crate::{
    error::AppError,
    services::{
        author_notifications::{MAX_API, TG_API, build_http_client},
        chat_hub::AutopublishEvent,
        oauth_secret,
    },
    state::AppState,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;
use uuid::Uuid;

static LAST_DZEN_TELEMETRY_EPOCH_SECS: AtomicU64 = AtomicU64::new(0);

pub fn valid_provider(provider: &str) -> bool {
    matches!(provider, "telegram" | "max" | "dzen_rss")
}

/// Проверяет формат идентификатора канала (Telegram `@username` / `-100...` или MAX `chat_id`).
pub fn valid_target_ref(provider: &str, target_ref: &str) -> bool {
    let t = target_ref.trim();
    if t.is_empty() || t.chars().count() > 160 || t.chars().any(char::is_whitespace) {
        return false;
    }
    match provider {
        "telegram" => {
            if let Some(slug) = t.strip_prefix('@') {
                slug.len() >= 4
                    && slug.len() <= 64
                    && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            } else {
                t.parse::<i64>().is_ok()
            }
        }
        "max" => t.parse::<i64>().is_ok() || t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':')),
        "dzen_rss" => true,
        _ => false,
    }
}

/// Ограничивает частоту записи телеметрии обхода краулера Дзена в БД (не чаще 1 раза в 60 сек),
/// защищая singleton-строку от lock-конкуренции при всплеске запросов к /news/dzen.xml.
pub fn should_record_dzen_fetch() -> bool {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let prev = LAST_DZEN_TELEMETRY_EPOCH_SECS.load(Ordering::Relaxed);
    if now_secs.saturating_sub(prev) < 60 {
        return false;
    }
    LAST_DZEN_TELEMETRY_EPOCH_SECS
        .compare_exchange(prev, now_secs, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

pub fn token_purpose(provider: &str) -> String {
    format!("autopublish/{provider}")
}

pub fn seal_token(provider: &str, token: &str) -> anyhow::Result<Vec<u8>> {
    oauth_secret::seal(token.as_bytes(), &token_purpose(provider))
}

pub fn open_token(provider: &str, cipher: &[u8]) -> anyhow::Result<String> {
    Ok(String::from_utf8(oauth_secret::open(
        cipher,
        &token_purpose(provider),
    )?)?)
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AutopublishSettings {
    pub enabled: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_start_hour: i16,
    pub quiet_end_hour: i16,
    pub min_interval_minutes: i32,
    pub default_utm_campaign: String,
    pub dzen_feed_enabled: bool,
    pub dzen_feed_title: String,
    pub dzen_feed_description: String,
    pub dzen_token_hash: Option<Vec<u8>>,
    pub dzen_last_fetched_at: Option<String>,
    pub dzen_last_user_agent: String,
}

#[derive(Clone, Debug)]
pub struct CachedChannelNode {
    pub id: Uuid,
    pub provider: String,
    pub label: String,
    pub target_ref: String,
    pub template_body: String,
    pub utm_source: String,
    pub attach_cover: bool,
    pub include_link_button: bool,
    pub button_label: String,
}

#[derive(Clone, Debug)]
pub struct CachedRouteEdge {
    pub source_kind: String,
    pub category_slug: String,
    pub channel_id: Uuid,
    pub priority: i32,
    pub auto_publish: bool,
    pub delay_minutes: i32,
}

#[derive(Clone, Debug)]
pub struct AutopublishGraphSnapshot {
    pub settings: AutopublishSettings,
    pub channels: HashMap<Uuid, CachedChannelNode>,
    pub edges: Vec<CachedRouteEdge>,
}

pub async fn load_settings(state: &AppState) -> Result<AutopublishSettings, AppError> {
    let row = sqlx::query_as::<_, AutopublishSettings>(
        "SELECT enabled, quiet_hours_enabled, quiet_start_hour, quiet_end_hour,
                min_interval_minutes, default_utm_campaign, dzen_feed_enabled,
                dzen_feed_title, dzen_feed_description, dzen_token_hash,
                to_char(dzen_last_fetched_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS dzen_last_fetched_at,
                dzen_last_user_agent
         FROM autopublish_settings
         WHERE singleton = true",
    )
    .fetch_optional(&state.db)
    .await?;
    Ok(row.unwrap_or(AutopublishSettings {
        enabled: false,
        quiet_hours_enabled: true,
        quiet_start_hour: 23,
        quiet_end_hour: 8,
        min_interval_minutes: 10,
        default_utm_campaign: "autopublish".into(),
        dzen_feed_enabled: true,
        dzen_feed_title: "Мир OpenCart — новости и релизы".into(),
        dzen_feed_description: "Официальные новости маркетплейса модулей OpenCart, обновления интеграций и анонсы.".into(),
        dzen_token_hash: None,
        dzen_last_fetched_at: None,
        dzen_last_user_agent: String::new(),
    }))
}

/// Загружает граф каналов и правил маршрутизации через Moka L1 (invalidation O(1) через autopublish_epoch).
pub async fn load_graph_cached(state: &AppState) -> Result<Arc<AutopublishGraphSnapshot>, AppError> {
    let epoch = state.cache.autopublish_epoch();
    let key = format!("autopublish:graph:{epoch}");
    state
        .cache
        .get_or_load(
            key,
            |snap: &AutopublishGraphSnapshot| {
                1024 + (snap.channels.len() as u32) * 256 + (snap.edges.len() as u32) * 128
            },
            || async {
                #[derive(sqlx::FromRow)]
                struct ChRow {
                    id: Uuid,
                    provider: String,
                    label: String,
                    target_ref: String,
                    template_body: String,
                    utm_source: String,
                    attach_cover: bool,
                    include_link_button: bool,
                    button_label: String,
                }
                #[derive(sqlx::FromRow)]
                struct EdgeRow {
                    source_kind: String,
                    category_slug: String,
                    channel_id: Uuid,
                    priority: i32,
                    auto_publish: bool,
                    delay_minutes: i32,
                }

                let settings_fut = load_settings(state);
                let ch_fut = async {
                    sqlx::query_as::<_, ChRow>(
                        "SELECT id, provider, label, target_ref, template_body, utm_source,
                                attach_cover, include_link_button, button_label
                         FROM autopublish_channels
                         WHERE enabled AND (provider = 'dzen_rss' OR token_ciphertext IS NOT NULL)",
                    )
                    .fetch_all(&state.db)
                    .await
                    .map_err(AppError::from)
                };
                let edge_fut = async {
                    sqlx::query_as::<_, EdgeRow>(
                        "SELECT source_kind, category_slug, channel_id, priority, auto_publish, delay_minutes
                         FROM autopublish_route_graph
                         WHERE enabled
                         ORDER BY source_kind, priority ASC, id ASC",
                    )
                    .fetch_all(&state.db)
                    .await
                    .map_err(AppError::from)
                };
                let (settings, ch_rows, edge_rows) =
                    tokio::try_join!(settings_fut, ch_fut, edge_fut)?;

                let channels = ch_rows
                    .into_iter()
                    .map(|c| {
                        (
                            c.id,
                            CachedChannelNode {
                                id: c.id,
                                provider: c.provider,
                                label: c.label,
                                target_ref: c.target_ref,
                                template_body: c.template_body,
                                utm_source: c.utm_source,
                                attach_cover: c.attach_cover,
                                include_link_button: c.include_link_button,
                                button_label: c.button_label,
                            },
                        )
                    })
                    .collect();

                let edges = edge_rows
                    .into_iter()
                    .map(|e| CachedRouteEdge {
                        source_kind: e.source_kind,
                        category_slug: e.category_slug,
                        channel_id: e.channel_id,
                        priority: e.priority,
                        auto_publish: e.auto_publish,
                        delay_minutes: e.delay_minutes,
                    })
                    .collect();

                Ok(AutopublishGraphSnapshot {
                    settings,
                    channels,
                    edges,
                })
            },
        )
        .await
}

pub struct EnqueueInput {
    pub source_kind: &'static str,
    pub source_id: Uuid,
    pub category_slug: String,
    pub title: String,
    pub excerpt: String,
    pub canonical_url: String,
    pub cover_url: String,
    pub tags: Vec<String>,
    pub allow_telegram: bool,
    pub allow_max: bool,
    pub dedupe_suffix: String,
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn format_hashtags(tags: &[String]) -> String {
    tags.iter()
        .filter_map(|raw| {
            let cleaned: String = raw
                .trim()
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("#{cleaned}"))
            }
        })
        .take(6)
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn append_utm(raw_url: &str, utm_source: &str, provider: &str, campaign: &str) -> String {
    let Ok(mut url) = Url::parse(raw_url) else {
        return raw_url.to_owned();
    };
    let source = if utm_source.trim().is_empty() {
        provider
    } else {
        utm_source.trim()
    };
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("utm_source", source);
        qp.append_pair("utm_medium", "autopublish");
        if !campaign.trim().is_empty() {
            qp.append_pair("utm_campaign", campaign.trim());
        }
    }
    url.to_string()
}

fn truncate_chars_safe(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = input.chars().take(keep).collect();
    out.push('…');
    out
}

pub fn render_post_body(
    provider: &str,
    template_body: &str,
    title: &str,
    excerpt: &str,
    target_url: &str,
    tags: &[String],
) -> String {
    let hashtags = format_hashtags(tags);
    if provider == "telegram" {
        let mut rendered = template_body
            .replace("{{title}}", &escape_html(title))
            .replace("{{excerpt}}", &escape_html(excerpt))
            .replace("{{url}}", &escape_html(target_url))
            .replace("{{tags}}", &escape_html(&hashtags));
        if rendered.trim().is_empty() {
            rendered = format!(
                "<b>{}</b>\n\n{}",
                escape_html(title),
                escape_html(excerpt)
            );
        }
        // Лимит текста Telegram Bot API — 4096 символов
        truncate_chars_safe(rendered.trim(), 4000)
    } else {
        let stripped = template_body
            .replace("<b>", "")
            .replace("</b>", "")
            .replace("<i>", "")
            .replace("</i>", "");
        let mut rendered = stripped
            .replace("{{title}}", title)
            .replace("{{excerpt}}", excerpt)
            .replace("{{url}}", target_url)
            .replace("{{tags}}", &hashtags);
        if !rendered.contains(target_url) {
            rendered.push_str("\n\n");
            rendered.push_str(target_url);
        }
        truncate_chars_safe(rendered.trim(), 3800)
    }
}

fn validate_cover_for_origin(state: &AppState, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        let origin = state.config.primary_origin.as_str().trim_end_matches('/');
        return Some(format!("{origin}{trimmed}"));
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && parsed.host_str().is_some_and(|h| {
            state
                .config
                .primary_origin
                .host_str()
                .is_some_and(|own| h.eq_ignore_ascii_case(own))
        })
    {
        return Some(parsed.to_string());
    }
    None
}

/// Решает граф маршрутизации в памяти (через Moka L1) и ставит посты в очередь `autopublish_outbox`.
pub async fn enqueue_event(state: &AppState, input: EnqueueInput) -> Result<usize, AppError> {
    let graph = load_graph_cached(state).await?;
    if !graph.settings.enabled {
        return Ok(0);
    }

    // Отбираем наиболее приоритетные активные рёбра графа для каждого уникального channel_id
    let mut matched_by_channel: HashMap<Uuid, &CachedRouteEdge> = HashMap::new();
    for edge in &graph.edges {
        if edge.source_kind != input.source_kind || !edge.auto_publish {
            continue;
        }
        if edge.category_slug != input.category_slug && !edge.category_slug.is_empty() {
            continue;
        }
        let Some(ch) = graph.channels.get(&edge.channel_id) else {
            continue;
        };
        if ch.provider == "dzen_rss" {
            continue;
        }
        if (ch.provider == "telegram" && !input.allow_telegram)
            || (ch.provider == "max" && !input.allow_max)
        {
            continue;
        }
        matched_by_channel
            .entry(edge.channel_id)
            .and_modify(|prev| {
                let exact_new = !edge.category_slug.is_empty();
                let exact_old = !prev.category_slug.is_empty();
                if (exact_new && !exact_old) || (exact_new == exact_old && edge.priority < prev.priority) {
                    *prev = edge;
                }
            })
            .or_insert(edge);
    }

    // Если в графе маршрутизации ещё нет рёбер, но активные каналы настроены — fallback на все активные каналы для source_kind='news'
    let mut targets: Vec<(&CachedChannelNode, i32)> = if matched_by_channel.is_empty()
        && input.source_kind == "news"
    {
        graph
            .channels
            .values()
            .filter(|ch| {
                (ch.provider == "telegram" && input.allow_telegram)
                    || (ch.provider == "max" && input.allow_max)
            })
            .map(|ch| (ch, 0))
            .collect()
    } else {
        matched_by_channel
            .into_values()
            .filter_map(|edge| graph.channels.get(&edge.channel_id).map(|ch| (ch, edge.delay_minutes)))
            .collect()
    };
    targets.sort_by_key(|(c, _)| c.id);

    let safe_cover = validate_cover_for_origin(state, &input.cover_url).unwrap_or_default();
    let mut enqueued = 0usize;

    for (channel, delay_minutes) in targets {
        let tracked_url = append_utm(
            &input.canonical_url,
            &channel.utm_source,
            &channel.provider,
            &graph.settings.default_utm_campaign,
        );
        let rendered_text = render_post_body(
            &channel.provider,
            &channel.template_body,
            &input.title,
            &input.excerpt,
            &tracked_url,
            &input.tags,
        );
        let dedupe_key = if input.dedupe_suffix.is_empty() {
            format!("{}:{}:{}", input.source_kind, input.source_id, channel.id)
        } else {
            format!(
                "{}:{}:{}:{}",
                input.source_kind, input.source_id, channel.id, input.dedupe_suffix
            )
        };
        let payload = json!({
            "title": input.title,
            "excerpt": input.excerpt,
            "url": tracked_url,
            "cover_url": if channel.attach_cover { &safe_cover } else { "" },
            "include_link_button": channel.include_link_button,
            "button_label": channel.button_label,
        });

        // Расчёт времени запуска с учётом задержки, минимальной паузы канала и тихих часов МСК
        let inserted: Option<Uuid> = sqlx::query_scalar(
            "WITH base AS (
                SELECT
                    s.quiet_hours_enabled,
                    s.quiet_start_hour,
                    s.quiet_end_hour,
                    greatest(
                        now() + make_interval(mins => $7),
                        coalesce(c.last_published_at + make_interval(mins => s.min_interval_minutes), now())
                    ) AS cand_utc
                FROM autopublish_channels c
                CROSS JOIN autopublish_settings s
                WHERE c.id = $2 AND s.singleton = true
             ),
             sched AS (
                SELECT
                    CASE
                        WHEN quiet_hours_enabled AND (
                            (quiet_start_hour < quiet_end_hour
                              AND extract(hour FROM cand_utc AT TIME ZONE 'Europe/Moscow')::int >= quiet_start_hour
                              AND extract(hour FROM cand_utc AT TIME ZONE 'Europe/Moscow')::int < quiet_end_hour)
                            OR
                            (quiet_start_hour > quiet_end_hour
                              AND (extract(hour FROM cand_utc AT TIME ZONE 'Europe/Moscow')::int >= quiet_start_hour
                                   OR extract(hour FROM cand_utc AT TIME ZONE 'Europe/Moscow')::int < quiet_end_hour))
                        )
                        THEN (
                            date_trunc('day', cand_utc AT TIME ZONE 'Europe/Moscow')
                            + CASE WHEN extract(hour FROM cand_utc AT TIME ZONE 'Europe/Moscow')::int >= quiet_end_hour
                                   THEN interval '1 day' ELSE interval '0 day' END
                            + make_interval(hours => quiet_end_hour)
                        ) AT TIME ZONE 'Europe/Moscow'
                        ELSE cand_utc
                    END AS next_run_at
                FROM base
             )
             INSERT INTO autopublish_outbox (
                dedupe_key, channel_id, source_kind, source_id,
                payload_json, rendered_text, status, next_run_at
             )
             SELECT $1, $2, $3, $4, $5, $6, 'queued', sched.next_run_at
             FROM sched
             ON CONFLICT (dedupe_key) DO NOTHING
             RETURNING id",
        )
        .bind(&dedupe_key)
        .bind(channel.id)
        .bind(input.source_kind)
        .bind(input.source_id)
        .bind(&payload)
        .bind(&rendered_text)
        .bind(delay_minutes.max(0))
        .fetch_optional(&state.db)
        .await?;

        if let Some(outbox_id) = inserted {
            enqueued += 1;
            state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
                id: outbox_id.to_string(),
                channel_label: channel.label.clone(),
                provider: channel.provider.clone(),
                source_kind: input.source_kind.to_owned(),
                status: "queued".into(),
                external_url: String::new(),
                last_error: String::new(),
            });
        }
    }

    Ok(enqueued)
}

/// Отменяет ещё не отправленные (queued) записи автопубликации при снятии новости с публикации.
pub async fn cancel_queued_for_source(
    state: &AppState,
    source_kind: &str,
    source_id: Uuid,
) -> Result<u64, AppError> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "UPDATE autopublish_outbox o
         SET status = 'cancelled', last_error = 'Снято с публикации до отправки', updated_at = now()
         FROM autopublish_channels c
         WHERE o.channel_id = c.id
           AND o.source_kind = $1
           AND o.source_id = $2
           AND o.status = 'queued'
         RETURNING o.id, c.label, c.provider",
    )
    .bind(source_kind)
    .bind(source_id)
    .fetch_all(&state.db)
    .await?;

    let count = rows.len() as u64;
    for (id, channel_label, provider) in rows {
        state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
            id: id.to_string(),
            channel_label,
            provider,
            source_kind: source_kind.to_owned(),
            status: "cancelled".into(),
            external_url: String::new(),
            last_error: "Снято с публикации до отправки".into(),
        });
    }
    Ok(count)
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn cdata_safe(html: &str) -> String {
    html.replace("]]>", "]]]]><![CDATA[>")
}

fn image_mime_for_url(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else {
        "image/jpeg"
    }
}

#[derive(Clone, Debug)]
pub struct CachedDzenFeed {
    pub xml: String,
    pub items_count: usize,
}

/// Генерирует Дзен RSS 2.0 XML и кэширует готовый фид в Moka L1 (O(1) инвалидация через content/autopublish epoch).
/// Возвращает `Arc<CachedDzenFeed>` без клонирования XML на каждый запрос.
pub async fn render_dzen_rss_cached(state: &AppState) -> Result<Arc<CachedDzenFeed>, AppError> {
    let c_epoch = state.cache.content_epoch();
    let a_epoch = state.cache.autopublish_epoch();
    let key = format!("autopublish:dzen_rss:{c_epoch}:{a_epoch}");

    state
        .cache
        .get_or_load(
            key,
            |feed: &CachedDzenFeed| (feed.xml.len() as u32).max(1024),
            || async {
                let graph = load_graph_cached(state).await?;
                let settings = &graph.settings;
                let origin = state.config.primary_origin.as_str().trim_end_matches('/');

                #[derive(sqlx::FromRow)]
                struct DzenNewsRow {
                    slug: String,
                    title: String,
                    excerpt: String,
                    content_html: String,
                    cover_url: String,
                    dzen_category: String,
                    tags: Vec<String>,
                    pub_rfc2822: String,
                }
                let rows: Vec<DzenNewsRow> = sqlx::query_as(
                    "SELECT slug, title, excerpt, content_html, cover_url, dzen_category, tags,
                            to_char(published_at AT TIME ZONE 'UTC', 'Dy, DD Mon YYYY HH24:MI:SS \"GMT\"') AS pub_rfc2822
                     FROM site_news
                     WHERE published_at IS NOT NULL
                       AND published_at <= now()
                       AND publish_dzen_rss
                     ORDER BY published_at DESC, id DESC
                     LIMIT 50",
                )
                .fetch_all(&state.db)
                .await?;

                let mut xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                     <rss version=\"2.0\" \
                     xmlns:content=\"http://purl.org/rss/1.0/modules/content/\" \
                     xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                     xmlns:media=\"http://search.yahoo.com/mrss/\" \
                     xmlns:atom=\"http://www.w3.org/2005/Atom\">\n\
                     <channel>\n\
                     <title>{}</title>\n\
                     <link>{}/news</link>\n\
                     <description>{}</description>\n\
                     <language>ru</language>\n\
                     <atom:link href=\"{}/news/dzen.xml\" rel=\"self\" type=\"application/rss+xml\"/>\n",
                    xml_escape(&settings.dzen_feed_title),
                    xml_escape(origin),
                    xml_escape(&settings.dzen_feed_description),
                    xml_escape(origin),
                );

                let count = rows.len();
                for item in rows {
                    use std::fmt::Write;
                    let canonical = format!("{origin}/news/{}", item.slug);
                    let clean_html = ammonia::clean(&item.content_html);
                    let full_cover = validate_cover_for_origin(state, &item.cover_url)
                        .unwrap_or_else(|| format!("{origin}/static/brand-logo-512.png"));
                    let enclosure_type = image_mime_for_url(&full_cover);

                    let _ = write!(
                        xml,
                        "<item>\n\
                         <title>{}</title>\n\
                         <link>{}</link>\n\
                         <pdalink>{}</pdalink>\n\
                         <guid isPermaLink=\"true\">{}</guid>\n\
                         <pubDate>{}</pubDate>\n\
                         <media:rating scheme=\"urn:simple\">nonadult</media:rating>\n\
                         <dc:creator>Мир OpenCart</dc:creator>\n\
                         <author>Мир OpenCart</author>\n\
                         <category>{}</category>\n",
                        xml_escape(&item.title),
                        xml_escape(&canonical),
                        xml_escape(&canonical),
                        xml_escape(&canonical),
                        xml_escape(&item.pub_rfc2822),
                        xml_escape(if item.dzen_category.trim().is_empty() {
                            "Технологии"
                        } else {
                            &item.dzen_category
                        }),
                    );
                    for tag in item.tags.iter().take(6) {
                        let clean_tag = tag.trim();
                        if !clean_tag.is_empty() {
                            let _ = write!(xml, "<category>{}</category>\n", xml_escape(clean_tag));
                        }
                    }
                    let _ = write!(
                        xml,
                        "<enclosure url=\"{}\" type=\"{}\" length=\"0\"/>\n\
                         <description><![CDATA[{}]]></description>\n\
                         <content:encoded><![CDATA[<figure><img src=\"{}\" alt=\"{}\"></figure>{}]]></content:encoded>\n\
                         </item>\n",
                        xml_escape(&full_cover),
                        enclosure_type,
                        cdata_safe(&item.excerpt),
                        xml_escape(&full_cover),
                        xml_escape(&item.title),
                        cdata_safe(&clean_html),
                    );
                }
                xml.push_str("</channel>\n</rss>");
                Ok(CachedDzenFeed {
                    xml,
                    items_count: count,
                })
            },
        )
        .await
}

async fn deliver_one(
    state: &AppState,
    provider: &str,
    target_ref: &str,
    token: &str,
    rendered_text: &str,
    payload: &Value,
) -> Result<(String, String), String> {
    let client = build_http_client(state, provider)
        .await
        .map_err(|e| format!("Ошибка инициализации HTTPS-клиента: {e}"))?;

    let post_url = payload["url"].as_str().unwrap_or_default();
    let cover_url = payload["cover_url"].as_str().unwrap_or_default();
    let include_btn = payload["include_link_button"].as_bool().unwrap_or(true);
    let button_label = payload["button_label"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Открыть на сайте");

    match provider {
        "telegram" => {
            let reply_markup = if include_btn && !post_url.is_empty() {
                Some(json!({
                    "inline_keyboard": [[{
                        "text": button_label,
                        "url": post_url
                    }]]
                }))
            } else {
                None
            };

            let use_photo = !cover_url.is_empty() && rendered_text.chars().count() <= 950;
            let (method, body) = if use_photo {
                let mut obj = json!({
                    "chat_id": target_ref,
                    "photo": cover_url,
                    "caption": rendered_text,
                    "parse_mode": "HTML",
                });
                if let Some(rm) = reply_markup {
                    obj["reply_markup"] = rm;
                }
                ("sendPhoto", obj)
            } else {
                let mut obj = json!({
                    "chat_id": target_ref,
                    "text": rendered_text,
                    "parse_mode": "HTML",
                    "disable_web_page_preview": false,
                });
                if let Some(rm) = reply_markup {
                    obj["reply_markup"] = rm;
                }
                ("sendMessage", obj)
            };

            let resp = client
                .post(format!("{TG_API}/bot{token}/{method}"))
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("Сбой сети Telegram: {e}"))?;
            let status = resp.status();
            let val: Value = resp
                .json()
                .await
                .map_err(|e| format!("Некорректный JSON Telegram ({status}): {e}"))?;
            if val["ok"].as_bool() != Some(true) {
                let desc = val["description"].as_str().unwrap_or("Неизвестная ошибка Bot API");
                return Err(format!("Telegram ({status}): {desc}"));
            }
            let msg_id = val["result"]["message_id"]
                .as_i64()
                .map(|id| id.to_string())
                .unwrap_or_default();
            let channel_slug = target_ref.trim().trim_start_matches('@');
            let ext_url = if !channel_slug.is_empty()
                && !channel_slug.starts_with('-')
                && !msg_id.is_empty()
            {
                format!("https://t.me/{channel_slug}/{msg_id}")
            } else {
                String::new()
            };
            Ok((msg_id, ext_url))
        }
        "max" => {
            let mut body = json!({
                "text": rendered_text,
                "notify": true,
            });
            if include_btn && !post_url.is_empty() {
                body["attachments"] = json!([{
                    "type": "inline_keyboard",
                    "payload": {
                        "buttons": [[{
                            "type": "link",
                            "text": button_label,
                            "url": post_url
                        }]]
                    }
                }]);
            }
            let mut req = client
                .post(format!("{MAX_API}/messages"))
                .header("Authorization", token)
                .json(&body);
            if let Ok(chat_id) = target_ref.trim().parse::<i64>() {
                req = req.query(&[("chat_id", chat_id)]);
            } else {
                req = req.query(&[("chat_id", target_ref.trim())]);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("Сбой сети MAX API: {e}"))?;
            let status = resp.status();
            let text_body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let compact = truncate_chars_safe(text_body.trim(), 320);
                return Err(format!("MAX API ({status}): {compact}"));
            }
            let val: Value = serde_json::from_str(&text_body).unwrap_or_default();
            let msg_id = val["message"]["body"]["mid"]
                .as_str()
                .or_else(|| val["message_id"].as_str())
                .unwrap_or_default()
                .to_owned();
            Ok((msg_id, String::new()))
        }
        _ => Err("Неподдерживаемый провайдер канала".into()),
    }
}

pub async fn send_test_post(state: &AppState, channel_id: Uuid) -> Result<Uuid, AppError> {
    let row: Option<(Uuid, String, String, Option<Vec<u8>>, String)> = sqlx::query_as(
        "SELECT id, provider, label, token_ciphertext, template_body
         FROM autopublish_channels
         WHERE id = $1",
    )
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((id, provider, label, token_cipher, template_body)) = row else {
        return Err(AppError::NotFound);
    };
    if provider == "dzen_rss" {
        return Err(AppError::BadRequest(
            "Для Дзен RSS используется лента /news/dzen.xml — отправка тестового поста не требуется.".into(),
        ));
    }
    if token_cipher.is_none() {
        return Err(AppError::BadRequest(
            "Сначала сохраните токен бота для этого канала.".into(),
        ));
    }
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let test_url = format!("{origin}/news");
    let rendered = render_post_body(
        &provider,
        &template_body,
        "Тестовая публикация из Мир OpenCart",
        "Проверка автопубликатора новостей и событий маркетплейса.",
        &test_url,
        &["OpenCart".into(), "МирOpenCart".into()],
    );
    let source_id = Uuid::now_v7();
    let dedupe_key = format!("test:{source_id}:{id}");
    let outbox_id: Uuid = sqlx::query_scalar(
        "INSERT INTO autopublish_outbox
            (dedupe_key, channel_id, source_kind, source_id, payload_json, rendered_text, status, next_run_at)
         VALUES ($1, $2, 'test', $3, $4, $5, 'queued', now())
         RETURNING id",
    )
    .bind(&dedupe_key)
    .bind(id)
    .bind(source_id)
    .bind(json!({
        "title": "Тестовая публикация из Мир OpenCart",
        "url": test_url,
        "cover_url": "",
        "include_link_button": true,
        "button_label": "Открыть новости",
    }))
    .bind(&rendered)
    .fetch_one(&state.db)
    .await?;

    state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
        id: outbox_id.to_string(),
        channel_label: label,
        provider,
        source_kind: "test".into(),
        status: "queued".into(),
        external_url: String::new(),
        last_error: String::new(),
    });
    Ok(outbox_id)
}

async fn process_one_outbox(state: &AppState) -> anyhow::Result<bool> {
    #[derive(sqlx::FromRow)]
    struct Claimed {
        id: Uuid,
        channel_id: Uuid,
        source_kind: String,
        payload_json: Value,
        rendered_text: String,
        attempts: i32,
        provider: String,
        label: String,
        target_ref: String,
        token_ciphertext: Option<Vec<u8>>,
        channel_enabled: bool,
    }

    // Восстанавливаем «зависшие» в status='sending' задачи после аварийного рестарта сервера (> 3 мин)
    let _ = sqlx::query(
        "UPDATE autopublish_outbox
         SET status = CASE WHEN attempts >= 4 THEN 'failed' ELSE 'queued' END,
             last_error = CASE WHEN attempts >= 4 THEN 'Таймаут отправки при перезапуске воркера' ELSE last_error END,
             next_run_at = now(),
             updated_at = now()
         WHERE status = 'sending' AND updated_at < now() - interval '3 minutes'",
    )
    .execute(&state.db)
    .await;

    let mut tx: Transaction<'_, Postgres> = state.db.begin().await?;
    let claimed: Option<Claimed> = sqlx::query_as(
        "WITH picked AS (
            SELECT o.id
            FROM autopublish_outbox o
            WHERE o.status = 'queued' AND o.next_run_at <= now()
            ORDER BY o.next_run_at ASC, o.id ASC
            LIMIT 1
            FOR UPDATE SKIP LOCKED
        ),
        upd AS (
            UPDATE autopublish_outbox o
            SET status = 'sending', attempts = o.attempts + 1, updated_at = now()
            FROM picked
            WHERE o.id = picked.id
            RETURNING o.id, o.channel_id, o.source_kind, o.payload_json, o.rendered_text, o.attempts
        )
        SELECT u.id, u.channel_id, u.source_kind, u.payload_json, u.rendered_text, u.attempts,
               c.provider, c.label, c.target_ref, c.token_ciphertext, c.enabled AS channel_enabled
        FROM upd u
        JOIN autopublish_channels c ON c.id = u.channel_id",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;

    let Some(job) = claimed else {
        return Ok(false);
    };

    if !job.channel_enabled {
        sqlx::query(
            "UPDATE autopublish_outbox
             SET status = 'skipped', last_error = 'Канал выключен', updated_at = now()
             WHERE id = $1",
        )
        .bind(job.id)
        .execute(&state.db)
        .await?;
        state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
            id: job.id.to_string(),
            channel_label: job.label,
            provider: job.provider,
            source_kind: job.source_kind,
            status: "skipped".into(),
            external_url: String::new(),
            last_error: "Канал выключен".into(),
        });
        return Ok(true);
    }

    let outcome: Result<(String, String), String> = match job.token_ciphertext.as_deref() {
        Some(cipher) => match open_token(&job.provider, cipher) {
            Ok(token) => {
                deliver_one(
                    state,
                    &job.provider,
                    &job.target_ref,
                    &token,
                    &job.rendered_text,
                    &job.payload_json,
                )
                .await
            }
            Err(e) => Err(format!("Ошибка расшифровки токена: {e}")),
        },
        None => Err("Токен канала не задан".into()),
    };

    match outcome {
        Ok((ext_id, ext_url)) => {
            sqlx::query(
                "UPDATE autopublish_outbox
                 SET status = 'published', external_message_id = $2, external_url = $3,
                     published_at = now(), last_error = '', updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.id)
            .bind(&ext_id)
            .bind(&ext_url)
            .execute(&state.db)
            .await?;

            sqlx::query(
                "UPDATE autopublish_channels
                 SET last_published_at = now(), last_error = '', sent_count = sent_count + 1, updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.channel_id)
            .execute(&state.db)
            .await?;

            state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
                id: job.id.to_string(),
                channel_label: job.label,
                provider: job.provider,
                source_kind: job.source_kind,
                status: "published".into(),
                external_url: ext_url,
                last_error: String::new(),
            });
        }
        Err(err_msg) => {
            let max_attempts = 4;
            let final_fail = job.attempts >= max_attempts;
            let new_status = if final_fail { "failed" } else { "queued" };
            let backoff_secs = match job.attempts {
                1 => 60_i64,
                2 => 300,
                _ => 900,
            };
            sqlx::query(
                "UPDATE autopublish_outbox
                 SET status = $2, last_error = $3,
                     next_run_at = now() + make_interval(secs => $4), updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.id)
            .bind(new_status)
            .bind(&err_msg)
            .bind(backoff_secs as f64)
            .execute(&state.db)
            .await?;

            sqlx::query(
                "UPDATE autopublish_channels
                 SET last_error = $2, fail_count = fail_count + CASE WHEN $3 THEN 1 ELSE 0 END, updated_at = now()
                 WHERE id = $1",
            )
            .bind(job.channel_id)
            .bind(&err_msg)
            .bind(final_fail)
            .execute(&state.db)
            .await?;

            state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
                id: job.id.to_string(),
                channel_label: job.label,
                provider: job.provider,
                source_kind: job.source_kind,
                status: new_status.into(),
                external_url: String::new(),
                last_error: err_msg,
            });
        }
    }

    Ok(true)
}

pub async fn worker(state: AppState) {
    loop {
        match process_one_outbox(&state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "autopublish worker cycle error"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
