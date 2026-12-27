//! Unified operational services (v40):
//! - Immutable staff audit log (`staff_audit_events`)
//! - Moka L1 read-only maintenance mode guard
//! - Real-time health snapshot via `tokio::try_join!`
//! - Deduplicated owner TG/MAX/Email alert state (`ops_alert_state`)
//! - PostgreSQL `LISTEN/NOTIFY` live bus (`miro_ops_live`) -> Axum SSE
//! - CSV formula-injection neutralization

use std::time::{Duration, Instant};

use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use serde_json::Value;
use sqlx::postgres::PgListener;
use uuid::Uuid;

use crate::{
    services::{chat_hub::OpsEvent, mail, site_flags},
    state::AppState,
};

#[derive(Debug, Clone)]
pub struct HealthProbe {
    pub db_ok: bool,
    pub db_latency_ms: u64,
    pub read_only_mode: bool,
    pub kkt_stuck_count: i64,
    pub failed_autopublish_7d: i64,
    pub failed_newsletter_7d: i64,
    pub overdue_tickets_count: i64,
    pub pending_b2b_invoices: i64,
    pub last_backup_status: String,
    pub last_backup_at: String,
    pub last_restore_check_status: String,
    pub last_restore_check_at: String,
}

impl HealthProbe {
    pub fn overall_status(&self) -> &'static str {
        if !self.db_ok || self.last_restore_check_status == "failed" {
            "degraded"
        } else if self.read_only_mode {
            "maintenance"
        } else if self.kkt_stuck_count > 0
            || self.overdue_tickets_count > 5
            || self.failed_autopublish_7d > 10
            || self.failed_newsletter_7d > 10
        {
            "attention"
        } else {
            "operational"
        }
    }
}

/// Neutralizes CSV formula injection (`=`, `+`, `-`, `@`, `\t`, `\r`).
pub fn csv_safe(raw: &str) -> String {
    let trimmed = raw.trim_start_matches(' ');
    let needs_prefix = matches!(
        trimmed.chars().next(),
        Some('=' | '+' | '-' | '@' | '\t' | '\r')
    );
    let inner = if needs_prefix {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    let escaped = inner.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

/// Append an immutable audit event for any privileged staff mutation.
#[allow(clippy::too_many_arguments)]
pub async fn record_audit(
    db: &sqlx::PgPool,
    actor_id: Option<Uuid>,
    actor_label: &str,
    area: &str,
    action: &str,
    target_type: &str,
    target_id: &str,
    summary: &str,
    metadata: Value,
) {
    let safe_label: String = actor_label.trim().chars().take(120).collect();
    let safe_action: String = action.trim().chars().take(80).collect();
    let safe_type: String = target_type.trim().chars().take(48).collect();
    let safe_id: String = target_id.trim().chars().take(80).collect();
    let safe_summary: String = summary.trim().chars().take(500).collect();
    let _ = sqlx::query(
        "INSERT INTO staff_audit_events
            (actor_id, actor_label, area, action, target_type, target_id, summary, metadata)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(actor_id)
    .bind(safe_label)
    .bind(area)
    .bind(safe_action)
    .bind(safe_type)
    .bind(safe_id)
    .bind(safe_summary)
    .bind(metadata)
    .execute(db)
    .await;
}

pub async fn load_read_only_cached(state: &AppState) -> bool {
    match site_flags::enabled(&state.db, site_flags::READ_ONLY_MAINTENANCE).await {
        Ok(val) => {
            state.cache.set_read_only(val);
            val
        }
        Err(_) => state.cache.is_read_only(),
    }
}

pub async fn set_read_only_mode(
    state: &AppState,
    actor_id: Uuid,
    actor_label: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    site_flags::save(&state.db, &[(site_flags::READ_ONLY_MAINTENANCE, enabled)]).await?;
    state.cache.set_read_only(enabled);
    record_audit(
        &state.db,
        Some(actor_id),
        actor_label,
        "ops",
        if enabled {
            "maintenance_on"
        } else {
            "maintenance_off"
        },
        "site_settings",
        site_flags::READ_ONLY_MAINTENANCE,
        if enabled {
            "Включён режим тихого обслуживания (Read-Only)"
        } else {
            "Выключен режим тихого обслуживания (Read-Only)"
        },
        serde_json::json!({ "enabled": enabled }),
    )
    .await;
    state.chat_hub.publish_ops_admin(OpsEvent::Updated {
        source: "maintenance".into(),
        entity_id: enabled.to_string(),
    });
    Ok(())
}

/// Axum middleware that gracefully blocks non-essential writes during Read-Only maintenance.
/// Always allows GET/HEAD/OPTIONS, `/admin/*`, `/auth/*`, `/unsubscribe/*`, `/webhooks/*`, and `/status`.
pub async fn maintenance_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if !state.cache.is_read_only() {
        return next.run(req).await;
    }
    let method = req.method();
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let path = req.uri().path();
    if path.starts_with("/admin/")
        || path == "/admin"
        || path.starts_with("/auth/")
        || path.starts_with("/unsubscribe/")
        || path.starts_with("/webhooks/")
        || path.starts_with("/api/v1/webhooks/")
        || path == "/status"
    {
        return next.run(req).await;
    }
    if req
        .headers()
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("application/json"))
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({
                "error": "maintenance_read_only",
                "message": "Площадка на коротком техническом обслуживании. Чтение и скачивания работают, изменения временно приостановлены."
            })),
        )
            .into_response();
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html(
            "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\"><title>Обслуживание — Мир OpenCart</title></head>\
             <body style=\"font-family:system-ui,sans-serif;max-width:560px;margin:64px auto;padding:24px;line-height:1.5;color:#111827\">\
             <h1 style=\"font-size:22px;margin:0 0 8px\">Короткое техническое обслуживание</h1>\
             <p style=\"color:#4b5563\">Витрина, документация и скачивание лицензий работают как обычно. Изменения и новые заказы временно приостановлены на несколько минут.</p>\
             <p><a href=\"/status\" style=\"color:#1d4ed8\">Проверить статус сервисов →</a></p></body></html>",
        ),
    )
        .into_response()
}

/// Collects the complete health snapshot in ONE single PostgreSQL round-trip
/// (avoids exhausting the pool under concurrent `/admin/ops` + `/status` traffic).
pub async fn collect_health_snapshot(state: &AppState) -> HealthProbe {
    let db_start = Instant::now();
    let row = sqlx::query_as::<_, (i64, i64, i64, i64, i64, String, String, String, String)>(
        "SELECT
            (SELECT count(*) FROM mspos_jobs
             WHERE fee_order IS NOT NULL AND ofd_at IS NULL AND created_at < now() - make_interval(mins => $1)),
            (SELECT count(*) FROM autopublish_outbox
             WHERE status = 'failed' AND updated_at >= now() - interval '7 days'),
            (SELECT count(*) FROM newsletter_deliveries
             WHERE status = 'failed' AND created_at >= now() - interval '7 days'),
            (SELECT count(*) FROM order_support_tickets
             WHERE status IN ('open', 'waiting_author') AND sla_due_at < now()),
            (SELECT count(*) FROM b2b_invoices
             WHERE status = 'issued'),
            coalesce((SELECT status FROM storage_backup_runs ORDER BY started_at DESC LIMIT 1), 'none'),
            coalesce((SELECT to_char(coalesce(finished_at, started_at) AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') FROM storage_backup_runs ORDER BY started_at DESC LIMIT 1), '—'),
            coalesce((SELECT status FROM ops_backup_restore_checks ORDER BY checked_at DESC LIMIT 1), 'none'),
            coalesce((SELECT to_char(checked_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') FROM ops_backup_restore_checks ORDER BY checked_at DESC LIMIT 1), '—')",
    )
    .bind(fee_delay_minutes())
    .fetch_one(&state.db)
    .await;
    let db_latency_ms = db_start.elapsed().as_millis() as u64;
    match row {
        Ok((
            kkt_stuck,
            fail_ap,
            fail_nl,
            overdue_t,
            open_b2b,
            last_backup_status,
            last_backup_at,
            last_restore_check_status,
            last_restore_check_at,
        )) => HealthProbe {
            db_ok: true,
            db_latency_ms,
            read_only_mode: state.cache.is_read_only(),
            kkt_stuck_count: kkt_stuck,
            failed_autopublish_7d: fail_ap,
            failed_newsletter_7d: fail_nl,
            overdue_tickets_count: overdue_t,
            pending_b2b_invoices: open_b2b,
            last_backup_status,
            last_backup_at,
            last_restore_check_status,
            last_restore_check_at,
        },
        Err(_) => HealthProbe {
            db_ok: false,
            db_latency_ms,
            read_only_mode: state.cache.is_read_only(),
            kkt_stuck_count: 0,
            failed_autopublish_7d: 0,
            failed_newsletter_7d: 0,
            overdue_tickets_count: 0,
            pending_b2b_invoices: 0,
            last_backup_status: "none".into(),
            last_backup_at: "—".into(),
            last_restore_check_status: "none".into(),
            last_restore_check_at: "—".into(),
        },
    }
}

/// Moka L1 singleflight cached health snapshot (15-second bucket + instant `ops_epoch` invalidation).
pub async fn get_health_snapshot_cached(state: &AppState) -> HealthProbe {
    let bucket = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 15);
    let key = format!("ops:health:{}:{bucket}", state.cache.ops_epoch());
    let st = state.clone();
    match state
        .cache
        .get_or_load::<HealthProbe, _, _>(key, |_| 256, move || async move {
            Ok(collect_health_snapshot(&st).await)
        })
        .await
    {
        Ok(arc) => (*arc).clone(),
        Err(_) => collect_health_snapshot(state).await,
    }
}

/// Upserts deduplicated alert state; returns true if owner notification should be dispatched now.
pub async fn upsert_alert_state(
    db: &sqlx::PgPool,
    alert_key: &str,
    severity: &str,
    title: &str,
    detail: &str,
    active: bool,
) -> bool {
    if !active {
        let _ = sqlx::query(
            "UPDATE ops_alert_state
             SET resolved_at = coalesce(resolved_at, now()), updated_at = now()
             WHERE alert_key = $1 AND resolved_at IS NULL",
        )
        .bind(alert_key)
        .execute(db)
        .await;
        return false;
    }
    let notify: Option<bool> = sqlx::query_scalar(
        "WITH changed AS (INSERT INTO ops_alert_state (alert_key, severity, title, detail, last_notified_at, resolved_at, updated_at)
         VALUES ($1, $2, $3, $4, now(), NULL, now())
         ON CONFLICT (alert_key) DO UPDATE SET
            severity = excluded.severity,
            title = excluded.title,
            detail = excluded.detail,
            resolved_at = NULL,
            updated_at = now(),
            last_notified_at = CASE
                WHEN ops_alert_state.last_notified_at IS NULL
                  OR ops_alert_state.resolved_at IS NOT NULL
                  OR (excluded.severity = 'critical' AND ops_alert_state.severity <> 'critical')
                  OR ops_alert_state.last_notified_at < now() - interval '6 hours'
                THEN now()
                ELSE ops_alert_state.last_notified_at
            END
         RETURNING alert_key, title, detail, last_notified_at
         ), notice AS (
            INSERT INTO payout_owner_notices(dedup,title,target)
            SELECT 'ops:' || alert_key || ':' || extract(epoch from last_notified_at)::text,
                   title || ' · ' || detail, '/admin/ops' FROM changed
            WHERE last_notified_at = now() AND alert_key IN ('disk_space','kkt_stuck')
            ON CONFLICT DO NOTHING
         ) SELECT last_notified_at = now() FROM changed",
    )
    .bind(alert_key)
    .bind(severity)
    .bind(title)
    .bind(detail)
    .fetch_optional(db)
    .await
    .inspect_err(|e| tracing::warn!(%e, "ops alert write failed"))
    .ok()
    .flatten();
    notify.unwrap_or(false)
}

/// Sends a deduplicated owner alert to Telegram when `OPS_ALERT_TG_BOT_TOKEN` & `OPS_ALERT_TG_CHAT_ID` are set.
async fn send_owner_tg_alert(title: &str, detail: &str) {
    let token = std::env::var("OPS_ALERT_TG_BOT_TOKEN").unwrap_or_default();
    let chat_id = std::env::var("OPS_ALERT_TG_CHAT_ID").unwrap_or_default();
    let token = token.trim();
    let chat_id = chat_id.trim();
    if token.is_empty() || chat_id.is_empty() {
        return;
    }
    static TG_ALERT_HTTP: std::sync::LazyLock<Option<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .pool_idle_timeout(Duration::from_secs(90))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        });
    let Some(http) = TG_ALERT_HTTP.as_ref() else {
        return;
    };
    let text = format!("[Мир OpenCart Ops]\n{title}\n{detail}");
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    if let Err(err) = http
        .post(&url)
        .json(&serde_json::json!({ "chat_id": chat_id, "text": text }))
        .send()
        .await
    {
        tracing::warn!(error_kind = ?err.status(), "ops telegram alert failed");
    }
}

static DEMAND_WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

// The unique generation fence covers retries and competing workers. The inbox,
// push outbox and the mail job are committed in one statement, before any SMTP.
const ENQUEUE_DEMAND: &str = "
    WITH matched AS (
        SELECT w.id, w.generation, w.user_id, w.topic_slug, hit.module_id
        FROM developer_demand_watches w
        JOIN users u ON u.id = w.user_id AND NOT u.is_anonymized
            AND u.email_verified_at IS NOT NULL AND u.email IS NOT NULL
        JOIN LATERAL (
            SELECT offer.module_id FROM demand_offers offer
            WHERE offer.topic_slug=w.topic_slug AND offer.version_hint=w.oc_version_hint
              AND offer.available_at >= w.consent_given_at
            ORDER BY offer.available_at,offer.module_id LIMIT 1
        ) hit ON true
        WHERE w.notified_at IS NULL AND w.unsubscribed_at IS NULL
          AND NOT EXISTS (SELECT 1 FROM demand_watch_deliveries d
                          WHERE d.watch_id = w.id AND d.generation = w.generation)
        ORDER BY w.consent_given_at, w.id LIMIT 64 FOR UPDATE OF w SKIP LOCKED
    ), jobs AS (
        INSERT INTO demand_watch_deliveries(watch_id,generation,user_id,module_id,topic_slug)
        SELECT id,generation,user_id,module_id,topic_slug FROM matched
        ON CONFLICT (watch_id,generation) DO NOTHING
        RETURNING id,user_id,module_id,topic_slug
    ), bell AS (
        INSERT INTO user_notifications(id,user_id,category,severity,title,body,href,dedupe_key)
        SELECT uuidv7(), j.user_id, 'module_updates','info',
               'Появился модуль по теме «'||j.topic_slug||'»', left(m.title,200),
               '/module/'||m.slug, 'demand-watch:'||j.id
        FROM jobs j JOIN modules m ON m.id=j.module_id
        RETURNING user_id,category,title,body,href,dedupe_key
    ), pushes AS (
        INSERT INTO web_push_outbox(id,subscription_id,user_id,category,urgency,title,body,url,tag)
        SELECT uuidv7(),s.id,b.user_id,b.category,'normal',b.title,b.body,b.href,b.dedupe_key
        FROM bell b JOIN web_push_subscriptions s ON s.user_id=b.user_id
        WHERE s.revoked_at IS NULL AND push_allowed(b.user_id,b.category)
    )
    SELECT user_id,title,href FROM bell";

const CLAIM_DEMAND: &str = "
    WITH picked AS (
        SELECT d.id
        FROM demand_watch_deliveries d
        JOIN developer_demand_watches w ON w.id=d.watch_id AND w.generation=d.generation
        JOIN users u ON u.id=d.user_id
        JOIN modules m ON m.id=d.module_id
        WHERE d.email_sent_at IS NULL AND d.cancelled_at IS NULL AND d.attempts<8
          AND d.next_attempt<=now() AND w.unsubscribed_at IS NULL AND w.notified_at IS NULL
          AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized AND u.email IS NOT NULL
          AND m.status='published' AND NOT m.is_demo
          AND EXISTS (SELECT FROM demand_offers o WHERE o.module_id=d.module_id
                      AND o.topic_slug=w.topic_slug AND o.version_hint=w.oc_version_hint)
        ORDER BY d.next_attempt,d.id LIMIT 4 FOR UPDATE OF d SKIP LOCKED
    )
    UPDATE demand_watch_deliveries d SET claim=gen_random_uuid(),
        attempts=attempts+1,next_attempt=now()+interval '3 minutes'
    FROM picked WHERE d.id=picked.id RETURNING d.id,d.claim";

const DEMAND_RECIPIENT: &str = "
    SELECT u.email,w.unsubscribe_token,w.topic_slug,m.title,m.slug,u.preferred_lang
    FROM demand_watch_deliveries d
    JOIN developer_demand_watches w ON w.id=d.watch_id AND w.generation=d.generation
    JOIN users u ON u.id=d.user_id
    JOIN modules m ON m.id=d.module_id
    WHERE d.id=$1 AND d.claim=$2 AND d.cancelled_at IS NULL
      AND w.unsubscribed_at IS NULL AND w.notified_at IS NULL
      AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized AND u.email IS NOT NULL
      AND m.status='published' AND NOT m.is_demo
          AND EXISTS (SELECT FROM demand_offers o WHERE o.module_id=d.module_id
                      AND o.topic_slug=w.topic_slug AND o.version_hint=w.oc_version_hint)";

const FINISH_DEMAND: &str = "
    WITH locked AS (
        SELECT w.id FROM developer_demand_watches w
        JOIN demand_watch_deliveries d ON d.watch_id=w.id AND d.generation=w.generation
        WHERE d.id=$1 AND d.claim=$2 AND w.unsubscribed_at IS NULL FOR UPDATE OF w
    ), completed AS (
        UPDATE demand_watch_deliveries SET claim=NULL,
            email_sent_at=CASE WHEN $3 THEN now() END,
            channel=CASE WHEN $3 THEN 'email_and_bell' ELSE 'bell_only' END,
            next_attempt=now()+make_interval(mins => 1 << attempts)
        WHERE id=$1 AND claim=$2 AND cancelled_at IS NULL AND watch_id IN (SELECT id FROM locked)
        RETURNING watch_id,generation
    )
    UPDATE developer_demand_watches w SET notified_at=now()
    FROM completed c WHERE $3 AND w.id=c.watch_id AND w.generation=c.generation
      AND w.unsubscribed_at IS NULL";

async fn deliver_demand(state: &AppState, id: Uuid, claim: Uuid) -> Result<(), sqlx::Error> {
    let Some((email, token, topic, title, slug, lang)) =
        sqlx::query_as::<_, (String, Uuid, String, String, String, String)>(DEMAND_RECIPIENT)
            .bind(id)
            .bind(claim)
            .fetch_optional(&state.db)
            .await?
    else {
        return Ok(());
    };
    let unsub_path = format!("/demand/unsubscribe/{token}");
    let sent = matches!(
        tokio::time::timeout(
            Duration::from_secs(30),
            mail::send_demand_notice(
                &state.config.primary_origin,
                &email,
                id,
                &topic,
                &title,
                &slug,
                &unsub_path,
                &lang
            ),
        )
        .await,
        Ok(Ok(()))
    );
    if !sent {
        tracing::warn!(%id, "demand email delivery failed");
    }
    sqlx::query(FINISH_DEMAND)
        .bind(id)
        .bind(claim)
        .bind(sent)
        .execute(&state.db)
        .await?;
    Ok(())
}

async fn dispatch_demand_watch_alerts(state: &AppState) -> Result<(), sqlx::Error> {
    let recipients = sqlx::query_as::<_, (Uuid, String, String)>(ENQUEUE_DEMAND)
        .fetch_all(&state.db)
        .await?;
    if !recipients.is_empty() {
        crate::services::web_push::wake_worker();
        for (user, title, href) in recipients {
            crate::services::dm_bridge::push_user_unread_counters(state, user).await;
            state.chat_hub.publish_user_live(
                user,
                crate::services::chat_hub::UserLiveEvent::ToastNotice {
                    kind: "info".to_owned(),
                    title,
                    href,
                },
            );
        }
    }
    // Bound the number of mail transports and avoid rescanning the whole watch
    // table on every four-item lease when a large cohort matches one release.
    for _ in 0..16 {
        let due = sqlx::query_as::<_, (Uuid, Uuid)>(CLAIM_DEMAND)
            .fetch_all(&state.db)
            .await?;
        let exhausted = due.len() < 4;
        let mut sends = tokio::task::JoinSet::new();
        for (id, claim) in due {
            let state = state.clone();
            sends.spawn(async move { deliver_demand(&state, id, claim).await });
        }
        while let Some(outcome) = sends.join_next().await {
            if !matches!(outcome, Ok(Ok(()))) {
                tracing::warn!("demand worker interrupted, job lease will expire");
            }
        }
        if exhausted {
            return Ok(());
        }
    }
    DEMAND_WAKE.notify_one();
    Ok(())
}

async fn demand_worker(state: &AppState) {
    loop {
        if let Err(e) = dispatch_demand_watch_alerts(state).await {
            tracing::warn!(%e, "demand watch queue error");
        }
        let _ = tokio::time::timeout(Duration::from_secs(60), DEMAND_WAKE.notified()).await;
    }
}

/// Dispatches pending buyer release emails claimed with `FOR UPDATE SKIP LOCKED`.
async fn dispatch_pending_release_emails(state: &AppState) {
    let claim = Uuid::now_v7();
    let rows: Vec<(Uuid, String, String, String, String)> = match sqlx::query_as(
        "WITH ready AS (
          SELECT a.id, u.email, m.title, m.slug, a.version FROM module_release_buyer_alerts a
          JOIN users u ON u.id=a.buyer_id JOIN modules m ON m.id=a.module_id
          JOIN module_releases r ON r.id=a.release_id AND r.module_id=m.id
          WHERE a.channel_email AND a.email_sent_at IS NULL AND a.retry_at<=now() AND a.send_attempts<5
          AND NOT u.is_anonymized AND u.email IS NOT NULL AND m.status='published'
          AND r.release_status='approved' AND m.current_version=a.version AND r.version=a.version
          AND EXISTS(SELECT FROM orders o JOIN order_items i ON i.order_id=o.id
            WHERE o.buyer_id=a.buyer_id AND i.module_id=m.id AND o.status='paid' AND i.refunded_by IS NULL)
          ORDER BY a.created_at LIMIT 10 FOR UPDATE OF a SKIP LOCKED)
         UPDATE module_release_buyer_alerts x SET email_claim=$1, retry_at=now()+interval '10 minutes',
          send_attempts=send_attempts+1 FROM ready WHERE x.id=ready.id
         RETURNING x.id,ready.email,ready.title,ready.slug,ready.version"
    ).bind(claim).fetch_all(&state.db).await {
        Ok(rows)=>rows,
        Err(_)=>{tracing::warn!("release mail claim failed");return}
    };
    for (aid, email, title, slug, version) in rows {
        let Some(clean) = mail::email_address(&email) else { continue; };
        let subject = format!("Вышло обновление {title} v{version}");
        let body = format!(
            "Для приобретённого вами модуля «{title}» доступна новая версия v{version}.\r\nСкачать обновление можно в личном кабинете."
        );
        let path = format!("/account/updates?module={slug}");
        let sent = matches!(tokio::time::timeout(std::time::Duration::from_secs(30),
            mail::send_plain_notice(&state.config.primary_origin, &clean, &subject, &body, &path)).await, Ok(Ok(_)));
        if sqlx::query("UPDATE module_release_buyer_alerts SET email_sent_at=CASE WHEN $3 THEN now() END,
             email_claim=NULL WHERE id=$1 AND email_claim=$2")
            .bind(aid).bind(claim).bind(sent).execute(&state.db).await.is_err() {
            tracing::warn!("release mail result unavailable");
        }
    }
}

fn bounded_env(key: &str, fallback: i32, bounds: std::ops::RangeInclusive<i32>) -> i32 {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
        .filter(|n| bounds.contains(n)).unwrap_or(fallback)
}

pub(crate) fn fee_delay_minutes() -> i32 {
    bounded_env("MIRO_FEE_ALERT_MINUTES", 10, 1..=1440)
}

fn disk_level(free: u64, warning: u64, critical: u64) -> &'static str {
    if free <= critical { "critical" } else if free <= warning { "warn" } else { "ok" }
}

async fn monitor_storage(state: &AppState) {
    let warning = bounded_env("MIRO_DISK_WARN_MIB", 4096, 1024..=1048576);
    let critical = bounded_env("MIRO_DISK_CRITICAL_MIB", 2048.min(warning / 2), 256..=warning-1);
    let (level, detail) = match rustix::fs::statvfs("/") {
        Ok(fs) => {
            let free = fs.f_bavail.saturating_mul(fs.f_frsize) >> 20;
            (disk_level(free, warning as u64, critical as u64),
             format!("Свободно {free} МиБ. Пороги предупреждения и критического уровня — {warning} и {critical} МиБ."))
        }
        Err(_) => ("warn", "Не удалось измерить свободное место.".to_owned()),
    };
    let title = "Свободное место на сервере";
    if upsert_alert_state(&state.db, "disk_space", level, title, &detail, level != "ok").await {
        tracing::warn!(level, %detail, "disk space alert");
        send_owner_tg_alert(title, &detail).await;
    }
}

#[test]
fn disk_alert_boundaries() {
    assert_eq!(disk_level(4097,4096,2048), "ok");
    assert_eq!(disk_level(4096,4096,2048), "warn");
    assert_eq!(disk_level(2048,4096,2048), "critical");
}

/// Background worker: auto-escalates overdue 48h SLA tickets, sends release emails,
/// and dispatches deduplicated owner health alerts.
pub async fn worker(state: AppState) {
    tokio::join!(demand_worker(&state), monitor_worker(&state));
}

async fn monitor_worker(state: &AppState) {
    let _ = load_read_only_cached(state).await;
    let mut interval = tokio::time::interval(Duration::from_secs(120));
    loop {
        interval.tick().await;
        monitor_storage(state).await;
        if let Err(e) = sqlx::query("DELETE FROM catalog_miss_topics WHERE last_seen < now() - interval '30 days'")
            .execute(&state.db).await {
            tracing::warn!(%e, "catalog topic retention");
        }
        let _ = crate::services::support_sla::auto_escalate_overdue(&state.db).await;
        dispatch_pending_release_emails(state).await;
        let probe = collect_health_snapshot(state).await;
        let alerts = [
            (
                "kkt_stuck",
                "critical",
                "Застряли чеки ККТ/ОФД",
                format!("Чеков комиссии без подтверждения ОФД дольше {} мин. — {}", fee_delay_minutes(), probe.kkt_stuck_count),
                probe.kkt_stuck_count > 0,
            ),
            (
                "autopublish_errors",
                "warn",
                "Ошибки очереди автопубликации",
                format!("{} ошибок за 7 дней", probe.failed_autopublish_7d),
                probe.failed_autopublish_7d >= 5,
            ),
            (
                "newsletter_errors",
                "warn",
                "Ошибки отправки дайджеста",
                format!("{} ошибок за 7 дней", probe.failed_newsletter_7d),
                probe.failed_newsletter_7d >= 5,
            ),
            (
                "backup_restore_failed",
                "critical",
                "Не прошла тестовая проверка бэкапа PostgreSQL",
                format!("Последняя проверка: {}", probe.last_restore_check_at),
                probe.last_restore_check_status == "failed",
            ),
        ];
        for (key, sev, title, detail, active) in alerts {
            if upsert_alert_state(&state.db, key, sev, title, &detail, active).await {
                send_owner_tg_alert(title, &detail).await;
            }
        }
    }
}

/// PostgreSQL `LISTEN/NOTIFY` listener for `miro_ops_live` -> Axum SSE `/admin/ops/stream`.
pub async fn live_listener(state: AppState) {
    loop {
        if let Ok(mut listener) = PgListener::connect(&state.config.database_url).await
            && listener.listen("miro_ops_live").await.is_ok()
            && listener.listen("miro_demand_available").await.is_ok()
        {
            while let Ok(note) = listener.recv().await {
                if note.channel()=="miro_demand_available" { DEMAND_WAKE.notify_one(); continue; }
                let parsed: Value = serde_json::from_str(note.payload()).unwrap_or(Value::Null);
                let source = parsed
                    .get("table")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ops")
                    .to_owned();
                let entity_id = parsed
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                state.cache.invalidate_ops();
                state
                    .chat_hub
                    .publish_ops_admin(OpsEvent::Updated { source, entity_id });
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::csv_safe;

    #[test]
    fn csv_safe_neutralizes_formula_injection() {
        assert_eq!(csv_safe("=SUM(A1:A2)"), "\"'=SUM(A1:A2)\"");
        assert_eq!(csv_safe("+79991112233"), "\"'+79991112233\"");
        assert_eq!(csv_safe("@cmd"), "\"'@cmd\"");
        assert_eq!(csv_safe("ООО \"Ромашка\""), "\"ООО \"\"Ромашка\"\"\"");
    }
}
