//! Consolidated P0 Growth Program & Analytics:
//! - GR-05: First 50 Authors Program (`5%` 90d -> `10%` 270d -> base schedule) on `commission_schedules`
//! - GR-04: Seller Domain Verification (DNS TXT / HTML meta) & Transfer Funnel Telemetry
//! - GR-06: Owner Cohort, Net Margin, Per-Module Conversion & CSV Export
//! - Automated Test-Channel Smoke Rollout (isolated `is_test_channel = true` targets only)

use axum::{
    Extension, Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::roadmap::{
    AdminProgram50Template, GrowthCohortRow, GrowthFunnelRow, GrowthModuleConversionRow,
    Program50SlotRow, TestChannelRunRow,
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
    customer,
    visitor::no_store,
};
use crate::{
    error::{AppError, HtmlTemplate},
    state::AppState,
};

const ACQUIRING_FEE_BPS: i64 = 240;

async fn require_approved_seller(state: &AppState, headers: &HeaderMap) -> Result<customer::Customer, AppError> {
    let user = customer::current(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    if !user.is_seller {
        return Err(AppError::Forbidden);
    }
    Ok(user)
}
 // 2.40% average CloudPayments/SBP effective acquiring cost

fn fmt_rub(kopecks: i64) -> String {
    let neg = kopecks < 0;
    let abs = kopecks.unsigned_abs();
    let rub = abs / 100;
    let kop = abs % 100;
    let sign = if neg { "−" } else { "" };
    if kop == 0 {
        format!("{sign}{rub} ₽")
    } else {
        format!("{sign}{rub},{kop:02} ₽")
    }
}

fn csv_cell(raw: &str) -> String {
    let safe = if raw.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    let escaped = safe.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

/// Fetches cohort retention, gross revenue, platform fee, estimated acquiring cost,
/// and net margin for third-party authors over the last 6 Moscow calendar months.
pub async fn load_cohorts(state: &AppState) -> Result<Vec<GrowthCohortRow>, AppError> {
    let rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "WITH first_order AS (
            SELECT o.buyer_id,
                   date_trunc('month', min(o.paid_at) AT TIME ZONE 'Europe/Moscow') AS cohort_m
            FROM orders o
            JOIN order_items i ON i.order_id = o.id
            JOIN modules m ON m.id = i.module_id AND NOT m.is_demo
            WHERE o.status = 'paid' AND o.paid_at IS NOT NULL
              AND o.buyer_id IS NOT NULL
              AND i.refunded_by IS NULL AND i.line_total_kopecks > 0
              AND i.seller_id <> $1
              AND NOT EXISTS (
                  SELECT 1 FROM cloudpayments_orders c
                  WHERE c.order_id = o.id AND (c.is_test OR c.smoke)
              )
            GROUP BY o.buyer_id
        ),
        cohort_sales AS (
            SELECT fo.cohort_m,
                   o.buyer_id,
                   o.id AS order_id,
                   i.line_total_kopecks,
                   i.platform_fee_kopecks
            FROM first_order fo
            JOIN orders o ON o.buyer_id = fo.buyer_id
            JOIN order_items i ON i.order_id = o.id
            JOIN modules m ON m.id = i.module_id AND NOT m.is_demo
            WHERE o.status = 'paid' AND o.paid_at IS NOT NULL
              AND i.refunded_by IS NULL AND i.line_total_kopecks > 0
              AND i.seller_id <> $1
              AND fo.cohort_m >= date_trunc('month', now() AT TIME ZONE 'Europe/Moscow') - interval '5 months'
              AND NOT EXISTS (
                  SELECT 1 FROM cloudpayments_orders c
                  WHERE c.order_id = o.id AND (c.is_test OR c.smoke)
              )
        ),
        buyer_orders AS (
            SELECT cohort_m, buyer_id, count(DISTINCT order_id) AS ord_cnt
            FROM cohort_sales
            GROUP BY cohort_m, buyer_id
        )
        SELECT to_char(cs.cohort_m, 'YYYY-MM') AS cohort_month,
               count(DISTINCT cs.buyer_id)::bigint AS buyers,
               coalesce((
                   SELECT count(*) FROM buyer_orders bo
                   WHERE bo.cohort_m = cs.cohort_m AND bo.ord_cnt > 1
               ), 0)::bigint AS repeat_buyers,
               count(DISTINCT cs.order_id)::bigint AS orders,
               coalesce(sum(cs.line_total_kopecks), 0)::bigint AS gross_kopecks,
               coalesce(sum(cs.platform_fee_kopecks), 0)::bigint AS fee_kopecks
        FROM cohort_sales cs
        GROUP BY cs.cohort_m
        ORDER BY cs.cohort_m DESC",
    )
    .bind(admin_access::OWNER)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(cohort_month, buyers, repeat_buyers, orders, gross, fee)| {
            let repeat_rate_pct = if buyers > 0 {
                format!("{:.1}%", (repeat_buyers as f64 * 100.0) / buyers as f64)
            } else {
                "0.0%".to_owned()
            };
            let est_acquiring = (gross * ACQUIRING_FEE_BPS) / 10_000;
            let net_margin = fee - est_acquiring;
            GrowthCohortRow {
                cohort_month,
                buyers,
                repeat_buyers,
                repeat_rate_pct,
                orders,
                gross_rub: fmt_rub(gross),
                platform_fee_rub: fmt_rub(fee),
                est_acquiring_rub: fmt_rub(est_acquiring),
                net_margin_rub: fmt_rub(net_margin),
            }
        })
        .collect())
}

/// Top modules by 30-day conversion and paid revenue for GR-06.
pub async fn load_module_conversions(
    state: &AppState,
) -> Result<Vec<GrowthModuleConversionRow>, AppError> {
    let rows: Vec<(Uuid, String, String, i64, i64, i64)> = sqlx::query_as(
        "WITH period AS (
            SELECT date_trunc('day', now(), 'Europe/Moscow') - interval '29 days' AS start_at
        ),
        visits AS (
            SELECT c.module_id, count(DISTINCT v.visitor_key)::bigint AS visits_30d
            FROM favorite_campaign c
            JOIN favorite_visit v ON v.campaign_id = c.id
            WHERE v.visited_at >= (SELECT start_at FROM period)
            GROUP BY c.module_id
        ),
        sales AS (
            SELECT i.module_id,
                   count(DISTINCT o.id)::bigint AS paid_orders,
                   coalesce(sum(i.line_total_kopecks), 0)::bigint AS rev_kopecks
            FROM orders o
            JOIN order_items i ON i.order_id = o.id
            WHERE o.status = 'paid' AND o.paid_at >= (SELECT start_at FROM period)
              AND i.refunded_by IS NULL AND i.line_total_kopecks > 0
              AND i.seller_id <> $1
              AND NOT EXISTS (
                  SELECT 1 FROM cloudpayments_orders c
                  WHERE c.order_id = o.id AND (c.is_test OR c.smoke)
              )
            GROUP BY i.module_id
        )
        SELECT m.id,
               m.title,
               m.slug,
               coalesce(v.visits_30d, 0)::bigint,
               coalesce(s.paid_orders, 0)::bigint,
               coalesce(s.rev_kopecks, 0)::bigint
        FROM modules m
        LEFT JOIN visits v ON v.module_id = m.id
        LEFT JOIN sales s ON s.module_id = m.id
        WHERE m.status = 'published' AND NOT m.is_demo AND m.seller_id <> $1
          AND (coalesce(v.visits_30d, 0) > 0 OR coalesce(s.paid_orders, 0) > 0)
        ORDER BY coalesce(s.rev_kopecks, 0) DESC, coalesce(v.visits_30d, 0) DESC
        LIMIT 25",
    )
    .bind(admin_access::OWNER)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(id, title, slug, visits_30d, paid_orders_30d, rev)| {
            let conversion_pct = if visits_30d > 0 {
                format!("{:.2}%", (paid_orders_30d as f64 * 100.0) / visits_30d as f64)
            } else {
                "—".to_owned()
            };
            GrowthModuleConversionRow {
                module_id: id.to_string(),
                title,
                slug,
                visits_30d,
                paid_orders_30d,
                conversion_pct,
                revenue_rub: fmt_rub(rev),
            }
        })
        .collect())
}

/// GR-04 Transfer Funnel rollup over the last 30 days.
pub async fn load_transfer_funnel(state: &AppState) -> Result<Vec<GrowthFunnelRow>, AppError> {
    let rows: Vec<(String, i64, i64, f64)> = sqlx::query_as(
        "SELECT stage,
                count(*)::bigint,
                count(DISTINCT seller_id)::bigint,
                coalesce(avg(active_seconds) / 60.0, 0.0)::double precision
         FROM transfer_funnel_events
         WHERE created_at >= now() - interval '30 days'
         GROUP BY stage
         ORDER BY CASE stage
             WHEN 'started' THEN 1
             WHEN 'domain_verified' THEN 2
             WHEN 'source_loaded' THEN 3
             WHEN 'drafts_created' THEN 4
             WHEN 'published' THEN 5
             ELSE 6
         END",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(stage, events, sellers, avg_min)| {
            let stage_label = match stage.as_str() {
                "started" => "1. Старт переноса",
                "domain_verified" => "2. Домен/профиль подтверждён",
                "source_loaded" => "3. Источник загружен",
                "drafts_created" => "4. Черновики созданы",
                "published" => "5. Опубликовано в каталоге",
                _ => "Прервано",
            }
            .to_owned();
            GrowthFunnelRow {
                stage_label,
                events,
                sellers,
                avg_minutes: format!("{avg_min:.1} мин"),
            }
        })
        .collect())
}

/// Exports GR-06 cohorts and net margin as RFC 4180 CSV with formula-injection protection.
pub async fn export_cohorts_csv(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    if admin.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let cohorts = load_cohorts(&state).await?;
    let mut csv = String::from(
        "cohort_month,buyers,repeat_buyers,repeat_rate_pct,orders,gross_rub,platform_fee_rub,est_acquiring_rub,net_margin_rub
",
    );
    for r in cohorts {
        csv.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}
",
            csv_cell(&r.cohort_month),
            r.buyers,
            r.repeat_buyers,
            csv_cell(&r.repeat_rate_pct),
            r.orders,
            csv_cell(&r.gross_rub),
            csv_cell(&r.platform_fee_rub),
            csv_cell(&r.est_acquiring_rub),
            csv_cell(&r.net_margin_rub),
        ));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                r#"attachment; filename="miropencart-growth-cohorts.csv""#,
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        csv,
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct NoticeQuery {
    #[serde(default)]
    notice: String,
}

/// Admin page: First 50 Authors Program (GR-05) & Automated Test-Channel Verification Console.
pub async fn admin_program50(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Query(q): Query<NoticeQuery>,
) -> Result<impl IntoResponse, AppError> {
    if admin.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }

    let raw_slots: Vec<(
        Uuid,
        i16,
        Uuid,
        String,
        String,
        i16,
        i16,
        i16,
        String,
        String,
        bool,
        bool,
        i64,
        i64,
    )> = sqlx::query_as(
        "SELECT p.id,
                p.slot_number,
                p.seller_id,
                coalesce(nullif(btrim(u.display_name), ''), u.email) AS seller_name,
                p.status,
                p.stage1_fee_bps,
                p.stage2_fee_bps,
                p.referral_cap_bps,
                to_char(p.stage1_ends_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(p.stage2_ends_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                (now() < p.stage1_ends_at) AS in_stage1,
                (now() >= p.stage1_ends_at AND now() < p.stage2_ends_at) AS in_stage2,
                coalesce(s.paid_orders, 0)::bigint,
                coalesce(s.gross_kopecks, 0)::bigint
         FROM author_launch_program p
         JOIN users u ON u.id = p.seller_id
         LEFT JOIN LATERAL (
             SELECT count(DISTINCT o.id) AS paid_orders,
                    coalesce(sum(i.line_total_kopecks), 0) AS gross_kopecks
             FROM order_items i
             JOIN orders o ON o.id = i.order_id
             WHERE i.seller_id = p.seller_id
               AND o.status = 'paid'
               AND i.refunded_by IS NULL
         ) s ON true
         ORDER BY p.slot_number ASC",
    )
    .fetch_all(&state.db)
    .await?;

    let used_slots = raw_slots
        .iter()
        .filter(|r| matches!(r.4.as_str(), "invited" | "active" | "completed"))
        .count() as i64;
    let remaining_slots = (50 - used_slots).max(0);

    let slots = raw_slots
        .into_iter()
        .map(
            |(
                id,
                slot_number,
                seller_id,
                seller_name,
                status,
                s1_bps,
                s2_bps,
                ref_cap_bps,
                stage1_ends,
                stage2_ends,
                in_s1,
                in_s2,
                paid_orders,
                gross,
            )| {
                let (stage_label, current_fee_pct) = if status != "active" {
                    (status.clone(), "базовый".to_owned())
                } else if in_s1 {
                    (
                        "Этап 1 (первые 90 дн.)".to_owned(),
                        format!("{:.1}%", s1_bps as f64 / 100.0),
                    )
                } else if in_s2 {
                    (
                        "Этап 2 (след. 9 мес.)".to_owned(),
                        format!("{:.1}%", s2_bps as f64 / 100.0),
                    )
                } else {
                    ("Завершён → базовый".to_owned(), "15.0%".to_owned())
                };
                Program50SlotRow {
                    id: id.to_string(),
                    slot_number,
                    seller_id: seller_id.to_string(),
                    seller_name,
                    status,
                    stage_label,
                    current_fee_pct,
                    referral_cap_pct: format!("{:.0}%", ref_cap_bps as f64 / 100.0),
                    stage1_ends,
                    stage2_ends,
                    paid_orders,
                    gross_rub: fmt_rub(gross),
                }
            },
        )
        .collect();

    let candidate_sellers: Vec<(String, String)> = sqlx::query_as(
        "SELECT u.id::text, coalesce(nullif(btrim(u.display_name), ''), u.email)
         FROM users u
         WHERE u.is_seller AND u.seller_status = 'approved' AND NOT u.is_anonymized
           AND u.id <> $1
           AND NOT EXISTS (SELECT 1 FROM author_launch_program p WHERE p.seller_id = u.id)
         ORDER BY u.created_at DESC
         LIMIT 100",
    )
    .bind(admin_access::OWNER)
    .fetch_all(&state.db)
    .await?;

    let test_channel_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM autopublish_channels WHERE is_test_channel AND enabled",
    )
    .fetch_one(&state.db)
    .await?;

    let raw_runs: Vec<(String, String, String, String, String, i32, String)> = sqlx::query_as(
        "SELECT to_char(r.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI:SS'),
                r.provider,
                c.label,
                r.cover_source,
                r.status,
                r.latency_ms,
                CASE WHEN r.status = 'ok' THEN r.remote_ref ELSE r.error_message END
         FROM autopublish_test_runs r
         JOIN autopublish_channels c ON c.id = r.channel_id
         ORDER BY r.created_at DESC
         LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;

    let test_runs = raw_runs
        .into_iter()
        .map(
            |(created_at, provider, channel_label, cover_source, status, latency_ms, detail)| {
                TestChannelRunRow {
                    created_at,
                    provider,
                    channel_label,
                    cover_source,
                    status,
                    latency_ms,
                    detail,
                }
            },
        )
        .collect();

    Ok(no_store(HtmlTemplate(AdminProgram50Template {
        used_slots,
        remaining_slots,
        slots,
        candidate_sellers,
        test_runs,
        test_channel_count,
        notice: q.notice,
    })))
}

#[derive(Deserialize)]
pub struct EnrollProgram50Form {
    seller_id: Uuid,
    #[serde(default = "default_ref_cap")]
    referral_cap_bps: i16,
    #[serde(default)]
    notes: String,
}

fn default_ref_cap() -> i16 {
    5000
}

/// Atomically assigns the next slot (1..=50) and registers both non-overlapping temporal
/// commission schedules (5% for 90d, 10% for next 270d) in `commission_schedules`.
pub async fn enroll_program50(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<EnrollProgram50Form>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = admin_access::management(&state, admin).await?;

    let ref_cap = form.referral_cap_bps.clamp(0, 10_000);
    let notes: String = form.notes.trim().chars().take(500).collect();

    // Serialize slot allocation across concurrent requests via advisory xact lock
    sqlx::query("SELECT pg_advisory_xact_lock(50502026)")
        .execute(&mut *tx)
        .await?;

    let next_slot: i16 = sqlx::query_scalar(
        "SELECT coalesce(max(slot_number), 0)::smallint + 1 FROM author_launch_program",
    )
    .fetch_one(&mut *tx)
    .await?;

    if next_slot > 50 {
        return Err(AppError::BadRequest(
            "Квота программы первых 50 авторов исчерпана.".into(),
        ));
    }

    let seller_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id = $1 AND is_seller AND seller_status = 'approved' AND NOT is_anonymized)",
    )
    .bind(form.seller_id)
    .fetch_one(&mut *tx)
    .await?;
    if !seller_ok {
        return Err(AppError::BadRequest(
            "Выбранный аккаунт не является одобренным автором.".into(),
        ));
    }

    let invite_code = format!("FIRST50-{:02}-{}", next_slot, &Uuid::now_v7().simple().to_string()[..8].to_uppercase());

    // Insert Stage 1 (5% for 90 days) and Stage 2 (10% for next 270 days) into temporal commission_schedules
    let stage1_id: Uuid = sqlx::query_scalar(
        "INSERT INTO commission_schedules (scope_kind, scope_id, fee_bps, effective_period, consent_policy, reason, created_by)
         VALUES ('seller', $1, 500, tstzrange(now(), now() + interval '90 days', '[)'), 'none', 'Программа первых 50 авторов — этап 1 (5%)', $2)
         RETURNING id",
    )
    .bind(form.seller_id)
    .bind(admin.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| AppError::BadRequest("У автора уже задано пересекающееся расписание комиссий на этот период.".into()))?;

    let stage2_id: Uuid = sqlx::query_scalar(
        "INSERT INTO commission_schedules (scope_kind, scope_id, fee_bps, effective_period, consent_policy, reason, created_by)
         VALUES ('seller', $1, 1000, tstzrange(now() + interval '90 days', now() + interval '360 days', '[)'), 'none', 'Программа первых 50 авторов — этап 2 (10%)', $2)
         RETURNING id",
    )
    .bind(form.seller_id)
    .bind(admin.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| AppError::BadRequest("Не удалось создать 2-й этап расписания комиссий (пересечение интервалов).".into()))?;

    sqlx::query(
        "INSERT INTO author_launch_program (
            slot_number, seller_id, status, invite_code, referral_cap_bps,
            stage1_fee_bps, stage2_fee_bps, started_at, stage1_ends_at, stage2_ends_at,
            stage1_schedule_id, stage2_schedule_id, enrolled_by, notes
         )
         VALUES (
            $1, $2, 'active', $3, $4,
            500, 1000, now(), now() + interval '90 days', now() + interval '360 days',
            $5, $6, $7, $8
         )",
    )
    .bind(next_slot)
    .bind(form.seller_id)
    .bind(invite_code)
    .bind(ref_cap)
    .bind(stage1_id)
    .bind(stage2_id)
    .bind(admin.user_id)
    .bind(notes)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=enrolled"))
}

#[derive(Deserialize)]
pub struct ToggleProgram50Form {
    status: String,
}

pub async fn update_program50_status(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<ToggleProgram50Form>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !matches!(form.status.as_str(), "active" | "paused" | "revoked") {
        return Err(AppError::BadRequest("Некорректный статус слота.".into()));
    }
    let mut tx = admin_access::management(&state, admin).await?;
    sqlx::query(
        "UPDATE author_launch_program SET status = $2, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(&form.status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=status_updated"))
}

#[derive(Deserialize)]
pub struct DomainVerifyRequest {
    domain: String,
    #[serde(default = "default_domain_method")]
    method: String,
}

fn default_domain_method() -> String {
    "dns_txt".to_owned()
}

fn sanitize_domain(raw: &str) -> Result<String, AppError> {
    let cleaned = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if cleaned.len() < 3
        || cleaned.len() > 190
        || !cleaned.contains('.')
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    {
        return Err(AppError::BadRequest("Укажите корректное доменное имя.".into()));
    }
    Ok(cleaned)
}

/// GR-04: Generates a deterministic verification challenge token for a seller domain
/// (DNS TXT `miropencart-verify=<token>` or HTML `<meta name="miropencart-verify" content="...">`).
pub async fn seller_request_domain_verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DomainVerifyRequest>,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_approved_seller(&state, &headers).await?;
    let domain = sanitize_domain(&req.domain)?;
    let method = match req.method.as_str() {
        "dns_txt" | "meta_tag" => req.method.as_str(),
        _ => return Err(AppError::BadRequest("Допустимы методы dns_txt или meta_tag.".into())),
    };
    let token = format!("moc-v1-{}", Uuid::now_v7().simple());
    let saved_token: String = sqlx::query_scalar(
        "INSERT INTO seller_domain_verifications (seller_id, domain, method, token)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (seller_id, domain)
         DO UPDATE SET method = EXCLUDED.method
         RETURNING token",
    )
    .bind(user.id)
    .bind(&domain)
    .bind(method)
    .bind(&token)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "domain": domain,
        "method": method,
        "token": saved_token,
        "dns_record": format!("miropencart-verify={saved_token}"),
        "meta_tag": format!(r#"<meta name="miropencart-verify" content="{saved_token}">"#)
    })))
}

#[derive(Deserialize)]
pub struct TransferFunnelPayload {
    stage: String,
    #[serde(default)]
    batch_id: Option<Uuid>,
    #[serde(default)]
    source_kind: String,
    #[serde(default)]
    modules_count: i32,
    #[serde(default)]
    active_seconds: i32,
    #[serde(default)]
    detail: String,
}

/// GR-04: Records active timing and step transitions during seller catalog migration.
pub async fn seller_record_transfer_funnel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<TransferFunnelPayload>,
) -> Result<StatusCode, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_approved_seller(&state, &headers).await?;
    if !matches!(
        payload.stage.as_str(),
        "started" | "domain_verified" | "source_loaded" | "drafts_created" | "published" | "abandoned"
    ) {
        return Err(AppError::BadRequest("Неизвестный этап воронки переноса.".into()));
    }
    let source_kind: String = payload.source_kind.trim().chars().take(48).collect();
    let detail: String = payload.detail.trim().chars().take(240).collect();
    sqlx::query(
        "INSERT INTO transfer_funnel_events (seller_id, batch_id, stage, source_kind, modules_count, active_seconds, detail)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(user.id)
    .bind(payload.batch_id)
    .bind(&payload.stage)
    .bind(if source_kind.is_empty() { "unknown" } else { &source_kind })
    .bind(payload.modules_count.clamp(0, 500))
    .bind(payload.active_seconds.clamp(0, 86_400))
    .bind(detail)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Automated Test-Channel Rollout Gate:
/// Enqueues a smoke announcement exclusively to channels marked `is_test_channel = true AND enabled`
/// and records cover readiness and delivery status in `autopublish_test_runs`.
/// Production channels (`is_test_channel = false`) are NEVER touched by this endpoint.
pub async fn admin_trigger_test_channel_rollout(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = admin_access::management(&state, admin).await?;

    let channels: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
        "SELECT id, provider, label, attach_cover
         FROM autopublish_channels
         WHERE is_test_channel = true AND enabled = true
         ORDER BY provider, id",
    )
    .fetch_all(&mut *tx)
    .await?;

    for (channel_id, provider, _, attach_cover) in channels {
        let cover_source = if attach_cover { "s3_or_local_jpeg" } else { "none" };
        let id = Uuid::now_v7();
        sqlx::query(
            "WITH job AS (
              INSERT INTO autopublish_outbox(dedupe_key,channel_id,source_kind,source_id,payload_json,rendered_text,status,next_run_at)
              SELECT 'rollout:'||id::text||':'||floor(extract(epoch from now())/60)::text,id,'test',$2,
               jsonb_build_object('target',target_ref,'test_only',true,'attach_cover',attach_cover,'url',$5::text),
               'Проверка доставки тестового канала Мир OpenCart','queued',now()
              FROM autopublish_channels WHERE id=$1 AND enabled AND is_test_channel AND provider<>'dzen_rss'
              ON CONFLICT(dedupe_key) DO NOTHING RETURNING id)
             INSERT INTO autopublish_test_runs(channel_id,provider,cover_source,status,outbox_id,triggered_by)
             SELECT $1,$3,$4,'queued',id,'admin_rollout_gate' FROM job"
        ).bind(channel_id).bind(id).bind(&provider).bind(cover_source)
          .bind(format!("{}/news",state.config.primary_origin.as_str().trim_end_matches('/')))
          .execute(&mut *tx).await?;
    }

    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=test_rollout_requested"))
}
