use crate::{
    error::AppError,
    services::{
        author_notifications::{MAX_API, TG_API, build_http_client},
        chat_hub::AutopublishEvent,
        oauth_secret,
    },
    state::AppState,
};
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
    matches!(provider, "telegram" | "max" | "vk" | "dzen_rss")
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
        "max" => t.parse::<i64>().is_ok_and(|v| v != 0),
        "vk" => t.parse::<i64>().is_ok_and(|v| v > 0 && t == v.to_string()),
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
                         WHERE enabled AND NOT is_test_channel AND (provider = 'dzen_rss' OR token_ciphertext IS NOT NULL)",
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
    pub allow_vk: bool,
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

fn extract_sentences(text: &str, max_count: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split_inclusive(['.', '!', '?']) {
        let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.chars().count() >= 12 {
            out.push(clean);
            if out.len() >= max_count {
                break;
            }
        }
    }
    if out.is_empty() {
        let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !clean.is_empty() {
            out.push(clean);
        }
    }
    out
}

fn extract_bullets(excerpt: &str) -> String {
    let parts = extract_sentences(excerpt, 3);
    if parts.len() <= 1 {
        return parts.into_iter().next().unwrap_or_default();
    }
    parts
        .into_iter()
        .map(|s| format!("— {s}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_takeaway(excerpt: &str) -> String {
    extract_sentences(excerpt, 1)
        .into_iter()
        .next()
        .unwrap_or_default()
}

fn default_discussion_prompt(tags: &[String]) -> &'static str {
    let has_opencart = tags.iter().any(|t| {
        let low = t.to_lowercase();
        low.contains("opencart") || low.contains("ocstore") || low.contains("php")
    });
    if has_opencart {
        "А вы уже проверили это на своём магазине OpenCart или ocStore? Делитесь опытом в комментариях."
    } else {
        "Как эти изменения отражаются на вашем интернет-магазине? Обсудим в комментариях."
    }
}

fn is_generic_template(tpl: &str) -> bool {
    let norm: String = tpl.replace("\\n", " ").split_whitespace().collect::<Vec<_>>().join(" ");
    norm.is_empty()
        || matches!(
            norm.as_str(),
            "{{title}} {{excerpt}} {{url}}"
                | "{{title}} {{excerpt}} {{tags}}"
                | "<b>{{title}}</b> {{excerpt}}"
                | "📢 <b>{{title}}</b> {{excerpt}} {{tags}}"
                | "<b>{{title}}</b> {{excerpt}} {{url}}"
                | "{{title}} {{excerpt}} {{url}} {{tags}}"
                | "<b>{{title}}</b> {{excerpt}} {{url}} {{tags}}"
        )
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
    let bullets = extract_bullets(excerpt);
    let takeaway = extract_takeaway(excerpt);
    let discussion = default_discussion_prompt(tags);

    if is_generic_template(template_body) {
        let native = match provider {
            "telegram" => {
                let mut s = format!("<b>{}</b>", escape_html(title.trim()));
                if !bullets.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&escape_html(&bullets));
                }
                if !target_url.is_empty() {
                    s.push_str("\n\nЧитать разбор: ");
                    s.push_str(&escape_html(target_url));
                }
                if !hashtags.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&escape_html(&hashtags));
                }
                return truncate_chars_safe(s.trim(), 4000);
            }
            "max" => {
                let mut s = title.trim().to_owned();
                if !takeaway.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&takeaway);
                }
                if !target_url.is_empty() {
                    s.push_str("\n\nПодробности: ");
                    s.push_str(target_url);
                }
                if !hashtags.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&hashtags);
                }
                return truncate_chars_safe(s.trim(), 3800);
            }
            "vk" => {
                let mut s = title.trim().to_owned();
                if !bullets.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&bullets);
                }
                s.push_str("\n\n");
                s.push_str(discussion);
                if !target_url.is_empty() {
                    s.push_str("\n\nПолный разбор: ");
                    s.push_str(target_url);
                }
                if !hashtags.is_empty() {
                    s.push_str("\n\n");
                    s.push_str(&hashtags);
                }
                return truncate_chars_safe(s.trim(), 3800);
            }
            _ => String::new(),
        };
        if !native.is_empty() {
            return native;
        }
    }

    if provider == "telegram" {
        let mut rendered = template_body
            .replace("{{title}}", &escape_html(title))
            .replace("{{excerpt}}", &escape_html(excerpt))
            .replace("{{bullets}}", &escape_html(&bullets))
            .replace("{{takeaway}}", &escape_html(&takeaway))
            .replace("{{discussion_prompt}}", &escape_html(discussion))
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
            .replace("{{bullets}}", &bullets)
            .replace("{{takeaway}}", &takeaway)
            .replace("{{discussion_prompt}}", discussion)
            .replace("{{url}}", target_url)
            .replace("{{tags}}", &hashtags);
        if !target_url.is_empty() && !rendered.contains(target_url) {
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

/// Resolve enabled delivery routes once, for both preview and enqueue.
fn targets<'a>(graph: &'a AutopublishGraphSnapshot, input: &EnqueueInput) -> Vec<(&'a CachedChannelNode, i32)> {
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
            || (ch.provider == "vk" && !input.allow_vk)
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

    // No implicit fan-out when a rule is disabled or absent.
    let mut targets: Vec<_> = matched_by_channel.into_values()
        .filter_map(|edge| graph.channels.get(&edge.channel_id).map(|ch| (ch, edge.delay_minutes)))
        .collect();
    targets.sort_by_key(|(c, _)| c.id);

    targets
}

fn base_text(
    channel: &CachedChannelNode,
    input: &EnqueueInput,
    tracked_url: &str,
    editorial: bool,
    d: &miropencart_templates::DispatchOptions,
) -> String {
    if editorial && is_generic_template(&channel.template_body) {
        return dispatch::formatted(
            &channel.provider,
            &input.title,
            &input.excerpt,
            tracked_url,
            channel.include_link_button,
            d,
        );
    }
    let mut announcement = input.excerpt.clone();
    if input.source_kind == "blog" && !is_generic_template(&channel.template_body) {
        announcement = match channel.provider.as_str() {
            "max" => extract_takeaway(&announcement),
            "vk" => format!(
                "{announcement}\n\n{}",
                default_discussion_prompt(&input.tags)
            ),
            _ => announcement,
        };
    }
    render_post_body(
        &channel.provider,
        &channel.template_body,
        &input.title,
        &announcement,
        tracked_url,
        &input.tags,
    )
}

pub async fn enqueue_event(state: &AppState, tx: &mut Transaction<'_, Postgres>,
    graph: &AutopublishGraphSnapshot, input: EnqueueInput) -> Result<Vec<AutopublishEvent>, AppError> {
    enqueue_with_sample(state,tx,graph,input,None).await
}

pub(crate) async fn enqueue_with_sample(state:&AppState,tx:&mut Transaction<'_,Postgres>,
    graph:&AutopublishGraphSnapshot,mut input:EnqueueInput,
    sample:Option<(Uuid,&str,&str)>) -> Result<Vec<AutopublishEvent>,AppError> {
    let editorial=matches!(input.source_kind,"news"|"blog");
    let d=if editorial { dispatch::options(&mut **tx).await? } else { Default::default() };
    let approved=if let Some((admin,body,token))=sample.filter(|s|!s.2.is_empty()) {
        Some(dispatch::preview::verify(admin,body,token,&input,graph,&d)?)
    } else {None};
    if editorial {
        dispatch::plan(tx,&mut input,graph,&d,approved.is_some()).await?;
    }
    if !graph.settings.enabled { return Ok(Vec::new()); }
    let targets=targets(graph,&input);
    let safe_cover = validate_cover_for_origin(state, &input.cover_url).unwrap_or_default();
    let mut enqueued = Vec::new();

    for (channel, delay_minutes) in targets {
        let tracked_url = append_utm(
            &input.canonical_url,
            &channel.utm_source,
            &channel.provider,
            &graph.settings.default_utm_campaign,
        );
        let rendered_text = if let Some(ref prepared)=approved {
            prepared.get(&channel.id).ok_or(AppError::EditConflict)?.clone()
        } else {
            base_text(channel,&input,&tracked_url,editorial,&d)
        };
        let dedupe_key = if input.dedupe_suffix.is_empty() {
            format!("{}:{}:{}", input.source_kind, input.source_id, channel.id)
        } else {
            format!(
                "{}:{}:{}:{}",
                input.source_kind, input.source_id, channel.id, input.dedupe_suffix
            )
        };
        let payload = json!({
            "target": channel.target_ref,
            "category": input.category_slug,
            "editorial": editorial,
            "rich": editorial && is_generic_template(&channel.template_body),
            "title": input.title,
            "excerpt": input.excerpt,
            "url": tracked_url,
            "attach_cover": channel.attach_cover,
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
             SELECT $1, $2, $3, $4, $5::jsonb || jsonb_build_object('version',
                 CASE WHEN $3='blog' THEN (SELECT extract(epoch FROM updated_at) FROM blog_posts WHERE id=$4)
                 ELSE (SELECT extract(epoch FROM updated_at) FROM site_news WHERE id=$4) END), $6, 'queued', sched.next_run_at
             FROM sched
             ON CONFLICT (dedupe_key) DO UPDATE SET
               payload_json=excluded.payload_json, rendered_text=excluded.rendered_text,
               next_run_at=excluded.next_run_at, updated_at=now(), status='queued',last_error=''
             WHERE autopublish_outbox.status IN ('queued','skipped')
               AND autopublish_outbox.attempts=0 AND autopublish_outbox.verified_at IS NULL
             RETURNING id",
        )
        .bind(&dedupe_key)
        .bind(channel.id)
        .bind(input.source_kind)
        .bind(input.source_id)
        .bind(&payload)
        .bind(&rendered_text)
        .bind(delay_minutes.max(0))
        .fetch_optional(&mut **tx)
        .await?;

        if let Some(outbox_id) = inserted {
            enqueued.push(AutopublishEvent::OutboxUpdated {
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
    tx: &mut Transaction<'_, Postgres>,
    source_kind: &str,
    source_id: Uuid,
) -> Result<Vec<AutopublishEvent>, AppError> {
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
    .fetch_all(&mut **tx)
    .await?;

    let mut events = Vec::with_capacity(rows.len());
    for (id, channel_label, provider) in rows {
        events.push(AutopublishEvent::OutboxUpdated {
            id: id.to_string(),
            channel_label,
            provider,
            source_kind: source_kind.to_owned(),
            status: "cancelled".into(),
            external_url: String::new(),
            last_error: "Снято с публикации до отправки".into(),
        });
    }
    Ok(events)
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
                    section: String,
                    guid: String,
                    direct: bool,
                    pub_rfc2822: String,
                }
                let rows: Vec<DzenNewsRow> = sqlx::query_as(
                    "SELECT slug,title,excerpt,content_html,cover_url,section,guid,direct,
                           to_char(published_at AT TIME ZONE 'UTC', 'Dy, DD Mon YYYY HH24:MI:SS \"GMT\"') AS pub_rfc2822
                     FROM (
                       (SELECT id,slug,title,excerpt,content_html,cover_url,published_at,'news' AS section,'' AS guid,dzen_publish AS direct
                        FROM site_news WHERE published_at<=now() AND publish_dzen_rss
                        ORDER BY published_at DESC,id DESC LIMIT 50)
                       UNION ALL
                       (SELECT p.id,p.slug,t.title,t.excerpt,t.content_html,coalesce(p.cover_url,''),p.published_at,'blog','urn:uuid:'||p.id::text,p.dzen_publish
                        FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
                        WHERE p.is_published AND (p.dzen_draft OR p.dzen_publish) AND p.published_at<=now()
                        ORDER BY p.published_at DESC,p.id DESC LIMIT 50)
                     ) feed ORDER BY published_at DESC,id DESC LIMIT 50",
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

                let mut count = 0;
                for item in rows {
                    use std::fmt::Write;
                    let canonical = format!("{origin}/{}/{}",item.section,item.slug);
                    let Some((cover,size))=covers::resolve(state,&item.cover_url,&item.title).await else {
                        tracing::warn!(section=%item.section, "omitting item with unavailable cover from Dzen feed");
                        continue;
                    };
                    count += 1;
                    // The enclosure and the inline figure share the same canonical AVIF.
                    let text = dzen::with_cover(origin,&item.content_html,&cover,&item.title);
                    let mode=if item.direct {"native-yes"} else {"native-draft"};
                    let link=xml_escape(&canonical);
                    let guid=if item.guid.is_empty(){format!("<guid isPermaLink=\"true\">{link}</guid>")}
                        else{format!("<guid isPermaLink=\"false\">{}</guid>",xml_escape(&item.guid))};
                    let _=write!(xml,"<item><title>{}</title><link>{link}</link><pdalink>{link}</pdalink>{guid}<pubDate>{}</pubDate>
                        <category>{mode}</category><category>format-article</category>
                        <dc:creator>Мир OpenCart</dc:creator>",xml_escape(&item.title),xml_escape(&item.pub_rfc2822));
                    let _=write!(xml,r#"<enclosure url="{}" type="image/avif" length="{size}"/>"#,xml_escape(&cover));
                    let _=writeln!(xml,"<description><![CDATA[{}]]></description><content:encoded><![CDATA[{}]]></content:encoded></item>",cdata_safe(&item.excerpt),cdata_safe(&text));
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

pub mod dzen;
mod covers;
mod transport;
pub(crate) mod dispatch;
mod vk_id;
use transport::{Failure,deliver_one};

pub async fn send_test_post(state: &AppState, channel_id: Uuid) -> Result<Uuid, AppError> {
    let row: Option<(Uuid, String, String, Option<Vec<u8>>, String, String, bool)> = sqlx::query_as(
        "SELECT id, provider, label, token_ciphertext, template_body, target_ref, attach_cover
         FROM autopublish_channels
         WHERE id = $1 AND enabled",
    )
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((id, provider, label, token_cipher, template_body, target_ref, attach_cover)) = row else {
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
    let minute = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()/60;
    let dedupe_key = format!("test:{minute}:{id}");
    let outbox_id: Uuid = sqlx::query_scalar(
        "INSERT INTO autopublish_outbox
            (dedupe_key, channel_id, source_kind, source_id, payload_json, rendered_text, status, next_run_at)
         VALUES ($1, $2, 'test', $3, $4, $5, 'queued', now())
         ON CONFLICT (dedupe_key) DO NOTHING RETURNING id",
    )
    .bind(&dedupe_key)
    .bind(id)
    .bind(source_id)
    .bind(json!({
        "title": "Тестовая публикация из Мир OpenCart",
        "url": test_url,
        "target": target_ref,
        "cover_url": "",
        "attach_cover": attach_cover,
        "include_link_button": true,
        "button_label": "Открыть новости",
    }))
    .bind(&rendered)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::BadRequest("Тест уже запрошен в эту минуту. Проверьте очередь.".into()))?;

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
        channel_id: Uuid,
        id: Uuid,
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

    // A worker can die after the remote commit but before the local acknowledgement.
    sqlx::query(
        "UPDATE autopublish_outbox SET status='unknown', updated_at=now(),
         last_error='Отправка прервана. Сверьте результат в канале.'
         WHERE status='sending' AND updated_at < now() - interval '3 minutes'",
    ).execute(&state.db).await?;

    let mut tx: Transaction<'_, Postgres> = state.db.begin().await?;
    let claimed: Option<Claimed> = sqlx::query_as(
        "WITH picked AS (
            SELECT o.id
            FROM autopublish_outbox o
            JOIN autopublish_channels c ON c.id=o.channel_id
            CROSS JOIN autopublish_settings s
            WHERE o.status = 'queued' AND o.next_run_at <= now()
              AND NOT EXISTS (SELECT FROM editorial_dispatch ed WHERE ed.kind=o.source_kind AND ed.source_id=o.source_id AND ed.adapt IN ('pending','working') AND ed.deadline>now())
              AND NOT EXISTS (SELECT FROM autopublish_outbox busy
                              WHERE busy.channel_id=c.id AND busy.status='sending')
              AND (o.source_kind='test' OR (s.enabled
                AND (c.last_published_at IS NULL OR c.last_published_at + make_interval(mins=>s.min_interval_minutes)<=now())
                AND NOT (s.quiet_hours_enabled AND
                  (extract(hour FROM now() AT TIME ZONE 'Europe/Moscow')::int-s.quiet_start_hour+24)%24
                    < (s.quiet_end_hour-s.quiet_start_hour+24)%24)))
            ORDER BY o.next_run_at ASC, o.id ASC
            LIMIT 1
            FOR UPDATE OF o,c SKIP LOCKED
        ),
        upd AS (
            UPDATE autopublish_outbox o
            SET status = 'sending', attempts = o.attempts + 1, updated_at = now()
            FROM picked
            WHERE o.id = picked.id
            RETURNING o.id, o.channel_id, o.source_kind, o.source_id, o.created_at, o.payload_json, o.rendered_text, o.attempts
        )
        SELECT u.id, u.channel_id, u.source_kind, u.payload_json, u.rendered_text, u.attempts,
               c.provider, c.label, c.target_ref, c.token_ciphertext, (c.enabled AND c.target_ref IS NOT DISTINCT FROM (u.payload_json->>'target')
                  AND CASE WHEN u.source_kind='test' THEN u.created_at>now()-interval '10 minutes' AND (u.payload_json->>'test_only' IS DISTINCT FROM 'true' OR c.is_test_channel)
                  ELSE NOT c.is_test_channel AND EXISTS (SELECT FROM autopublish_route_graph r
                    WHERE r.channel_id=c.id AND r.source_kind=u.source_kind AND r.auto_publish AND r.enabled
                      AND (r.category_slug='' OR r.category_slug=u.payload_json->>'category'))
                  AND (u.source_kind<>'blog' OR EXISTS (SELECT FROM blog_posts p WHERE p.id=u.source_id AND p.is_published AND p.published_at<=now()
                    AND to_jsonb(extract(epoch FROM p.updated_at))=u.payload_json->'version'))
                  AND (u.source_kind NOT IN ('module_new','module_release') OR EXISTS(
                    SELECT FROM press_events e JOIN modules m ON m.id=e.module_id WHERE e.news_id=u.source_id AND m.status='published' AND NOT m.is_demo AND e.kind=u.source_kind AND coalesce(m.current_version,'')=e.version))
                  AND (u.source_kind NOT IN ('news','module_new','module_release') OR EXISTS (
                    SELECT FROM site_news n WHERE n.id=u.source_id AND n.published_at<=now()
                    AND to_jsonb(extract(epoch FROM n.updated_at))=u.payload_json->'version'
                    AND CASE c.provider WHEN 'max' THEN n.publish_max WHEN 'vk' THEN n.publish_vk
                        WHEN 'telegram' THEN n.publish_tg ELSE false END))
                  END) IS TRUE AS channel_enabled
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
             SET status = 'skipped', attempts = attempts - 1, last_error = 'Проверьте канал, маршрут, срок теста или версию новости', updated_at = now()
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
            last_error: "Проверьте канал, маршрут, срок теста или версию новости".into(),
        });
        return Ok(true);
    }

    let credential = if job.provider == "vk" {
        vk_id::access(state, job.channel_id, &job.target_ref).await
    } else {
        job.token_ciphertext.as_deref()
            .and_then(|cipher| open_token(&job.provider, cipher).ok())
            .ok_or_else(|| Failure::Rejected("Проверьте токен канала и ключ шифрования".into()))
    };
    let outcome = match credential {
        Ok(token) => deliver_one(job.id, state, &job.provider, &job.target_ref, &token,
            &job.rendered_text, &job.payload_json).await,
        Err(error) => Err(error),
    };
    let (status, error, delay, remote_id, url) = match outcome {
        Ok((id,url)) => ("published",String::new(),0.,id,url),
        Err(failure) => {
            let (status,error,delay)=failure.disposition(job.attempts);
            (status,error,delay,String::new(),String::new())
        }
    };
    sqlx::query(
        "WITH finished AS (
            UPDATE autopublish_outbox SET status=$2, last_error=$3,
                next_run_at=now()+make_interval(secs=>$4), updated_at=now(),
                external_message_id=$5, external_url=$6,
                published_at=CASE WHEN $2='published' THEN now() END
            WHERE id=$1 AND status='sending' AND attempts=$7
            RETURNING channel_id
         )
         UPDATE autopublish_channels c SET updated_at=now(), last_error=$3,
            sent_count=sent_count+($2='published')::int,
            fail_count=fail_count+($2='failed')::int,
            last_published_at=CASE WHEN $2='published' THEN now() ELSE last_published_at END
         FROM finished WHERE c.id=finished.channel_id"
    )
    .bind(job.id).bind(status).bind(&error).bind(delay).bind(remote_id).bind(&url).bind(job.attempts)
    .execute(&state.db).await?;
    state.chat_hub.publish_autopublish(AutopublishEvent::OutboxUpdated {
        id:job.id.to_string(),channel_label:job.label,provider:job.provider,
        source_kind:job.source_kind,status:status.into(),external_url:url,last_error:error,
    });

    Ok(true)
}

pub async fn worker(state: AppState) {
    tokio::join!(send_loop(&state), dispatch::worker(&state),dispatch::report::worker(&state));
}
async fn send_loop(state: &AppState) {
    vk_id::preflight(state).await;
    loop {
        let slot = state.priority.admit().await;
        match process_one_outbox(state).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "autopublish worker cycle error"),
        }
        drop(slot);
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_native_formatting_differs_across_tg_max_vk() {
        let excerpt = "ФНС обновила формат чеков для интернет-магазинов. Старые шаблоны нужно проверить до конца месяца. Разбираем настройки модулей OpenCart.";
        let tags = vec!["OpenCart".to_owned(), "54ФЗ".to_owned()];
        let tg = render_post_body("telegram", "", "Обновление 54-ФЗ & чеки", excerpt, "https://miropencart.ru/blog/54fz", &tags);
        let max = render_post_body("max", "", "Обновление 54-ФЗ", excerpt, "https://miropencart.ru/blog/54fz", &tags);
        let vk = render_post_body("vk", "", "Обновление 54-ФЗ", excerpt, "https://miropencart.ru/blog/54fz", &tags);

        assert!(tg.contains("<b>Обновление 54-ФЗ &amp; чеки</b>"));
        assert!(tg.contains("— ФНС обновила формат чеков"));
        assert!(!max.contains("<b>"));
        assert!(max.len() < vk.len());
        assert!(vk.contains("комментариях"));
    }

    #[test]
    fn custom_template_placeholders_expand_cleanly() {
        let body = render_post_body(
            "vk",
            "{{title}}\n{{bullets}}\n{{discussion_prompt}}\n{{url}}",
            "Релиз ocStore",
            "Вышло обновление безопасности. Исправлена совместимость с PHP 8.3.",
            "https://miropencart.ru/blog/ocstore",
            &["ocStore".to_owned()],
        );
        assert!(body.contains("— Вышло обновление безопасности."));
        assert!(body.contains("OpenCart или ocStore"));
        assert!(body.contains("https://miropencart.ru/blog/ocstore"));
    }
}
