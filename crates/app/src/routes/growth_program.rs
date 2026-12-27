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
            SELECT c.module_id, count(DISTINCT v.visitor_id)::bigint AS visits_30d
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

    #[derive(sqlx::FromRow)]
    struct Program50RawRow {
        id: Uuid,
        slot_number: i16,
        seller_id: Uuid,
        seller_name: String,
        status: String,
        stage1_fee_bps: i16,
        stage2_fee_bps: i16,
        referral_cap_bps: i16,
        promo_zero_scope: String,
        promo_zero_sales_limit: i32,
        promo_zero_gmv_cap_kopecks: i64,
        promo_zero_days: i32,
        stage1_days: i32,
        stage2_days: i32,
        direct_traffic_fee_bps: Option<i16>,
        stage1_ends: String,
        stage2_ends: String,
        in_stage1: bool,
        in_stage2: bool,
        paid_orders: i64,
        gross_kopecks: i64,
    }

    let direct_default: i16 = sqlx::query_scalar(
        "SELECT direct_traffic_fee_bps FROM author_fee_policy WHERE singleton"
    ).fetch_one(&state.db).await?;
    let raw_slots: Vec<Program50RawRow> = sqlx::query_as(
        "SELECT p.id,
                p.slot_number,
                p.seller_id,
                coalesce(nullif(btrim(u.display_name), ''), u.email) AS seller_name,
                p.status,
                p.stage1_fee_bps,
                p.stage2_fee_bps,
                p.referral_cap_bps,
                p.promo_zero_scope,
                p.promo_zero_sales_limit,
                p.promo_zero_gmv_cap_kopecks,
                p.promo_zero_days,
                p.stage1_days,
                p.stage2_days,
                p.direct_traffic_fee_bps,
                to_char(p.stage1_ends_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY') AS stage1_ends,
                to_char(p.stage2_ends_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY') AS stage2_ends,
                (now() < p.stage1_ends_at) AS in_stage1,
                (now() >= p.stage1_ends_at AND now() < p.stage2_ends_at) AS in_stage2,
                coalesce(s.paid_orders, 0)::bigint AS paid_orders,
                coalesce(s.gross_kopecks, 0)::bigint AS gross_kopecks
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

    let used_slots = raw_slots.len() as i64;
    let remaining_slots = (50 - used_slots).max(0);

    let slots = raw_slots
        .into_iter()
        .map(|r| {
            let (stage_label, current_fee_pct) = if r.status != "active" {
                (r.status.clone(), "базовый".to_owned())
            } else if r.in_stage1 {
                (
                    format!("Этап 1 ({} дн.)", r.stage1_days),
                    format!("{}%", pct_input(r.stage1_fee_bps)),
                )
            } else if r.in_stage2 {
                (
                    format!("Этап 2 ({} дн.)", r.stage2_days),
                    format!("{}%", pct_input(r.stage2_fee_bps)),
                )
            } else {
                ("Завершён → базовый".to_owned(), "Базовый".to_owned())
            };
            let gmv_rub = r.promo_zero_gmv_cap_kopecks / 100;
            let promo_zero_summary = match r.promo_zero_scope.as_str() {
                "per_module" if r.promo_zero_sales_limit > 0 => {
                    format!("0%: {} продаж / {} ₽ на каждый модуль ({} дн.)", r.promo_zero_sales_limit, gmv_rub, r.promo_zero_days)
                }
                "per_seller" if r.promo_zero_sales_limit > 0 => {
                    format!("0%: {} продаж / {} ₽ на автора ({} дн.)", r.promo_zero_sales_limit, gmv_rub, r.promo_zero_days)
                }
                _ => "Без 0%-квоты".to_owned(),
            };
            Program50SlotRow {
                id: r.id.to_string(),
                slot_number: r.slot_number,
                seller_id: r.seller_id.to_string(),
                seller_name: r.seller_name,
                status: r.status,
                stage_label,
                current_fee_pct,
                referral_cap_pct: format!("{}%", pct_input(r.referral_cap_bps)),
                promo_zero_summary,
                direct_traffic_pct: format!("{}%", pct_input(r.direct_traffic_fee_bps.unwrap_or(direct_default))),
                promo_zero_scope: r.promo_zero_scope,
                promo_zero_sales_limit: r.promo_zero_sales_limit,
                promo_zero_gmv_cap_rub: gmv_rub,
                promo_zero_days: r.promo_zero_days,
                stage1_fee_input: pct_input(r.stage1_fee_bps),
                stage1_days: r.stage1_days,
                stage2_fee_input: pct_input(r.stage2_fee_bps),
                stage2_days: r.stage2_days,
                direct_override_pct: r.direct_traffic_fee_bps.map(pct_input).unwrap_or_default(),
                referral_cap_input: pct_input(r.referral_cap_bps),
                stage1_ends: r.stage1_ends,
                stage2_ends: r.stage2_ends,
                paid_orders: r.paid_orders,
                gross_rub: fmt_rub(r.gross_kopecks),
            }
        })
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
        direct_default_pct: pct_input(direct_default),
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
    #[serde(default)]
    preset: String,
    #[serde(default = "default_promo_scope")]
    promo_zero_scope: String,
    #[serde(default = "default_zero_sales")]
    promo_zero_sales_limit: i32,
    #[serde(default = "default_zero_gmv_rub")]
    promo_zero_gmv_cap_rub: i64,
    #[serde(default = "default_zero_days")]
    promo_zero_days: i32,
    #[serde(default = "default_stage1_bps")]
    stage1_fee_bps: i16,
    #[serde(default)]
    stage1_fee_input: String,
    #[serde(default = "default_stage1_days")]
    stage1_days: i32,
    #[serde(default = "default_stage2_bps")]
    stage2_fee_bps: i16,
    #[serde(default)]
    stage2_fee_input: String,
    #[serde(default = "default_stage2_days")]
    stage2_days: i32,
    #[serde(default)]
    direct_traffic_fee_bps: String,
    #[serde(default = "default_ref_cap")]
    referral_cap_bps: i16,
    #[serde(default)]
    referral_cap_input: String,
    #[serde(default)]
    notes: String,
}

fn default_promo_scope() -> String { "per_module".to_owned() }
fn default_zero_sales() -> i32 { 10 }
fn default_zero_gmv_rub() -> i64 { 30_000 }
fn default_zero_days() -> i32 { 180 }
fn default_stage1_bps() -> i16 { 500 }
fn default_stage1_days() -> i32 { 90 }
fn default_stage2_bps() -> i16 { 1000 }
fn default_stage2_days() -> i32 { 270 }

pub(super) fn pct_input(bps: i16) -> String {
    format!("{}.{:02}", bps/100, bps%100).trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn parse_direct_pct(raw: &str) -> Result<Option<i16>, AppError> {
    parse_pct(raw,50)
}

fn parse_pct(raw: &str, max: i16) -> Result<Option<i16>, AppError> {
    let value = raw.trim();
    if value.is_empty() { return Ok(None); }
    let invalid = || AppError::BadRequest(format!("Укажите значение от 0 до {max}% с точностью до сотых."));
    let (whole, digits) = value.split_once(['.', ',']).unwrap_or((value,""));
    if digits.len() > 2 || !whole.bytes().chain(digits.bytes()).all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let pct: i16 = whole.parse().map_err(|_| invalid())?;
    if pct > max { return Err(invalid()); }
    let rate = pct * 100 + digits.bytes().zip([10,1]).map(|(c, p)| i16::from(c-b'0') * p).sum::<i16>();
    if rate > max * 100 { return Err(invalid()); }
    Ok(Some(rate))
}

#[derive(Deserialize)]
pub struct DirectPolicyForm { direct_pct: String }

pub async fn update_direct_policy(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<DirectPolicyForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let rate = parse_direct_pct(&form.direct_pct)?
        .ok_or_else(|| AppError::BadRequest("Укажите общую ставку.".into()))?;
    let mut tx = admin_access::management(&state, admin).await?;
    sqlx::query("UPDATE author_fee_policy SET direct_traffic_fee_bps=$1, updated_by=$2, updated_at=now() WHERE singleton RETURNING singleton")
        .bind(rate).bind(admin.user_id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=direct_updated"))
}

#[cfg(test)]
mod fee_tests {
    use super::*;
    #[test]
    fn direct_rates_are_exact_and_blank_inherits() {
        for rate in 0..=5000 {
            assert_eq!(parse_direct_pct(&pct_input(rate)).unwrap(), Some(rate));
        }
        assert_eq!(parse_direct_pct("").unwrap(), None);
        assert_eq!(parse_direct_pct("7,01").unwrap(), Some(701));
        for value in ["-3", "50.01", "0.001", "8000", "7e0", "NaN"] {
            assert!(parse_direct_pct(value).is_err());
        }
    }
}

fn default_ref_cap() -> i16 { 5000 }

struct ResolvedProgramTerms {
    promo_zero_scope: String,
    promo_zero_sales_limit: i32,
    promo_zero_gmv_cap_kopecks: i64,
    promo_zero_days: i32,
    stage1_fee_bps: i16,
    stage1_days: i32,
    stage2_fee_bps: i16,
    stage2_days: i32,
    direct_traffic_fee_bps: Option<i16>,
    referral_cap_bps: i16,
}

fn resolve_terms(
    preset: &str,
    scope: &str,
    sales_limit: i32,
    gmv_rub: i64,
    zero_days: i32,
    s1_bps: i16,
    s1_days: i32,
    s2_bps: i16,
    s2_days: i32,
    direct_bps: Option<i16>,
    ref_cap: i16,
) -> ResolvedProgramTerms {
    match preset {
        "catalog_launch" => ResolvedProgramTerms {
            promo_zero_scope: "per_module".to_owned(),
            promo_zero_sales_limit: 10,
            promo_zero_gmv_cap_kopecks: 3_000_000,
            promo_zero_days: 180,
            stage1_fee_bps: 500,
            stage1_days: 90,
            stage2_fee_bps: 1000,
            stage2_days: 270,
            direct_traffic_fee_bps: direct_bps,
            referral_cap_bps: 5000,
        },
        "big_migration" => ResolvedProgramTerms {
            promo_zero_scope: "per_module".to_owned(),
            promo_zero_sales_limit: 20,
            promo_zero_gmv_cap_kopecks: 6_000_000,
            promo_zero_days: 180,
            stage1_fee_bps: 500,
            stage1_days: 180,
            stage2_fee_bps: 1000,
            stage2_days: 180,
            direct_traffic_fee_bps: direct_bps,
            referral_cap_bps: 5000,
        },
        "classic_5_10" => ResolvedProgramTerms {
            promo_zero_scope: "disabled".to_owned(),
            promo_zero_sales_limit: 0,
            promo_zero_gmv_cap_kopecks: 0,
            promo_zero_days: 0,
            stage1_fee_bps: 500,
            stage1_days: 90,
            stage2_fee_bps: 1000,
            stage2_days: 270,
            direct_traffic_fee_bps: direct_bps,
            referral_cap_bps: 5000,
        },
        _ => {
            let clean_scope = match scope {
                "per_module" | "per_seller" | "disabled" => scope.to_owned(),
                _ => "per_module".to_owned(),
            };
            ResolvedProgramTerms {
                promo_zero_scope: clean_scope,
                promo_zero_sales_limit: sales_limit.clamp(0, 500),
                promo_zero_gmv_cap_kopecks: gmv_rub.clamp(0, 1_000_000) * 100,
                promo_zero_days: zero_days.clamp(0, 1095),
                stage1_fee_bps: s1_bps.clamp(0, 5000),
                stage1_days: s1_days.clamp(1, 1095),
                stage2_fee_bps: s2_bps.clamp(0, 5000),
                stage2_days: s2_days.clamp(1, 1095),
                direct_traffic_fee_bps: direct_bps,
                referral_cap_bps: ref_cap.clamp(0, 10_000),
            }
        }
    }
}

/// Atomically assigns the next slot (1..=50) with flexible 0% launch quota (default 10 sales / 30 000 RUB per module),
/// configurable Stage 1 & Stage 2 commission schedules, and Direct Author Traffic (default 5%).
pub async fn enroll_program50(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<EnrollProgram50Form>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = admin_access::management(&state, admin).await?;

    let terms = resolve_terms(
        form.preset.trim(),
        form.promo_zero_scope.trim(),
        form.promo_zero_sales_limit,
        form.promo_zero_gmv_cap_rub,
        form.promo_zero_days,
        parse_pct(&form.stage1_fee_input, 50)?.unwrap_or(form.stage1_fee_bps),
        form.stage1_days,
        parse_pct(&form.stage2_fee_input, 50)?.unwrap_or(form.stage2_fee_bps),
        form.stage2_days,
        parse_direct_pct(&form.direct_traffic_fee_bps)?,
        parse_pct(&form.referral_cap_input, 100)?.unwrap_or(form.referral_cap_bps),
    );
    let notes: String = form.notes.trim().chars().take(500).collect();

    sqlx::query("SELECT pg_advisory_xact_lock(50502026)")
        .execute(&mut *tx)
        .await?;

    let next_slot: i16 = sqlx::query_scalar(
        "SELECT (coalesce(max(slot_number), 0) + 1)::smallint FROM author_launch_program",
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
    let total_days = terms.stage1_days + terms.stage2_days;

    let stage1_id: Uuid = sqlx::query_scalar(
        "INSERT INTO commission_schedules (scope_kind, scope_id, fee_bps, effective_period, consent_policy, reason, created_by)
         VALUES ('seller', $1, $2, tstzrange(now(), now() + make_interval(days => $3), '[)'), 'none', 'Программа роста авторов — этап 1', $4)
         RETURNING id",
    )
    .bind(form.seller_id)
    .bind(terms.stage1_fee_bps)
    .bind(terms.stage1_days)
    .bind(admin.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| AppError::BadRequest("У автора уже задано пересекающееся расписание комиссий на этот период.".into()))?;

    let stage2_id: Uuid = sqlx::query_scalar(
        "INSERT INTO commission_schedules (scope_kind, scope_id, fee_bps, effective_period, consent_policy, reason, created_by)
         VALUES ('seller', $1, $2, tstzrange(now() + make_interval(days => $3), now() + make_interval(days => $4), '[)'), 'none', 'Программа роста авторов — этап 2', $5)
         RETURNING id",
    )
    .bind(form.seller_id)
    .bind(terms.stage2_fee_bps)
    .bind(terms.stage1_days)
    .bind(total_days)
    .bind(admin.user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| AppError::BadRequest("Не удалось создать 2-й этап расписания комиссий (пересечение интервалов).".into()))?;

    sqlx::query(
        "INSERT INTO author_launch_program (
            slot_number, seller_id, status, invite_code, referral_cap_bps,
            stage1_fee_bps, stage2_fee_bps, started_at, stage1_ends_at, stage2_ends_at,
            stage1_schedule_id, stage2_schedule_id, enrolled_by, notes,
            promo_zero_scope, promo_zero_sales_limit, promo_zero_gmv_cap_kopecks,
            promo_zero_days, stage1_days, stage2_days, direct_traffic_fee_bps, starts_on_first_publish, first_published_at
         )
         VALUES (
            $1, $2, 'active', $3, $4,
            $5, $6, now(), now() + make_interval(days => $7), now() + make_interval(days => $8),
            $9, $10, $11, $12,
            $13, $14, $15, $16, $7, $17, $18, true,
            CASE WHEN EXISTS (SELECT FROM modules WHERE seller_id=$2 AND status='published' AND NOT is_demo) THEN now() END
         )",
    )
    .bind(next_slot)
    .bind(form.seller_id)
    .bind(invite_code)
    .bind(terms.referral_cap_bps)
    .bind(terms.stage1_fee_bps)
    .bind(terms.stage2_fee_bps)
    .bind(terms.stage1_days)
    .bind(total_days)
    .bind(stage1_id)
    .bind(stage2_id)
    .bind(admin.user_id)
    .bind(notes)
    .bind(&terms.promo_zero_scope)
    .bind(terms.promo_zero_sales_limit)
    .bind(terms.promo_zero_gmv_cap_kopecks)
    .bind(terms.promo_zero_days)
    .bind(terms.stage2_days)
    .bind(terms.direct_traffic_fee_bps)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=enrolled"))
}

#[derive(Deserialize)]
pub struct UpdateProgram50TermsForm {
    #[serde(default = "default_promo_scope")]
    promo_zero_scope: String,
    #[serde(default = "default_zero_sales")]
    promo_zero_sales_limit: i32,
    #[serde(default = "default_zero_gmv_rub")]
    promo_zero_gmv_cap_rub: i64,
    #[serde(default = "default_zero_days")]
    promo_zero_days: i32,
    #[serde(default = "default_stage1_bps")]
    stage1_fee_bps: i16,
    #[serde(default)]
    stage1_fee_input: String,
    #[serde(default = "default_stage1_days")]
    stage1_days: i32,
    #[serde(default = "default_stage2_bps")]
    stage2_fee_bps: i16,
    #[serde(default)]
    stage2_fee_input: String,
    #[serde(default = "default_stage2_days")]
    stage2_days: i32,
    #[serde(default)]
    direct_traffic_fee_bps: String,
    #[serde(default = "default_ref_cap")]
    referral_cap_bps: i16,
    #[serde(default)]
    referral_cap_input: String,
}

/// Updates an existing enrolled author's flexible commission constructor parameters.
pub async fn update_program50_terms(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<UpdateProgram50TermsForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    let mut tx = admin_access::management(&state, admin).await?;

    let terms = resolve_terms(
        "custom",
        form.promo_zero_scope.trim(),
        form.promo_zero_sales_limit,
        form.promo_zero_gmv_cap_rub,
        form.promo_zero_days,
        parse_pct(&form.stage1_fee_input, 50)?.unwrap_or(form.stage1_fee_bps),
        form.stage1_days,
        parse_pct(&form.stage2_fee_input, 50)?.unwrap_or(form.stage2_fee_bps),
        form.stage2_days,
        parse_direct_pct(&form.direct_traffic_fee_bps)?,
        parse_pct(&form.referral_cap_input, 100)?.unwrap_or(form.referral_cap_bps),
    );

    let existing: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT stage1_schedule_id, stage2_schedule_id FROM author_launch_program WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((s1_id, s2_id)) = existing else {
        return Err(AppError::NotFound);
    };

    let total_days = terms.stage1_days + terms.stage2_days;
    let (Some(s1), Some(s2)) = (s1_id, s2_id) else {
        return Err(AppError::BadRequest("Не найдены оба тарифных периода автора.".into()));
    };
    // Update the shrinking side first so the immediate WITHOUT OVERLAPS constraint
    // remains true even at the intermediate statement boundary.
    let extend_first: bool = sqlx::query_scalar(
        "SELECT started_at + make_interval(days => $2) > stage1_ends_at FROM author_launch_program WHERE id=$1"
    ).bind(id).bind(terms.stage1_days).fetch_one(&mut *tx).await?;
    let mut steps = [(s1, 0, terms.stage1_days, terms.stage1_fee_bps),
                     (s2, terms.stage1_days, total_days, terms.stage2_fee_bps)];
    if extend_first { steps.reverse(); }
    for (sid, from_day, until_day, rate) in steps {
        sqlx::query("UPDATE commission_schedules c SET fee_bps=$2, effective_period=tstzrange(
                       p.started_at + make_interval(days => $3), p.started_at + make_interval(days => $4), '[)')
                     FROM author_launch_program p
                     WHERE c.id=$1 AND c.scope_kind='seller' AND c.scope_id=p.seller_id AND p.id=$5 RETURNING c.id")
            .bind(sid).bind(rate).bind(from_day).bind(until_day).bind(id)
            .fetch_one(&mut *tx).await.map_err(|e| match e {
                sqlx::Error::Database(ref db) if matches!(db.code().as_deref(), Some("23P01" | "23505")) =>
                    AppError::BadRequest("Периоды пересекаются с другим тарифом автора.".into()),
                other => other.into()
            })?;
    }

    sqlx::query(
        "UPDATE author_launch_program
         SET promo_zero_scope = $2,
             promo_zero_sales_limit = $3,
             promo_zero_gmv_cap_kopecks = $4,
             promo_zero_days = $5,
             stage1_fee_bps = $6,
             stage1_days = $7,
             stage2_fee_bps = $8,
             stage2_days = $9,
             stage1_ends_at = started_at + make_interval(days => $7),
             stage2_ends_at = started_at + make_interval(days => $10),
             direct_traffic_fee_bps = $11,
             referral_cap_bps = $12,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(&terms.promo_zero_scope)
    .bind(terms.promo_zero_sales_limit)
    .bind(terms.promo_zero_gmv_cap_kopecks)
    .bind(terms.promo_zero_days)
    .bind(terms.stage1_fee_bps)
    .bind(terms.stage1_days)
    .bind(terms.stage2_fee_bps)
    .bind(terms.stage2_days)
    .bind(total_days)
    .bind(terms.direct_traffic_fee_bps)
    .bind(terms.referral_cap_bps)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Redirect::to("/admin/authors/program50?notice=terms_updated"))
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
