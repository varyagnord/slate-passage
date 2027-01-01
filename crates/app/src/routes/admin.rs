use axum::{
    Form, Json,
    extract::{Extension, Query, State},
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminTemplate, ConsentView};
use serde::Deserialize;

use crate::{
    error::{AppError, HtmlTemplate},
    state::AppState,
};

#[derive(Deserialize)]
pub struct DashboardQuery {
    #[serde(default)]
    pub saved: bool,
    #[serde(default)]
    pub screenshot_saved: bool,
}

pub async fn dashboard(
    State(state): State<AppState>,
    Extension(actor): Extension<super::auth::AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let kpi_fut = async {
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, Option<String>)>(
            "WITH paid AS (
                SELECT o.id,o.total_kopecks,o.status FROM orders o
                LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
                LEFT JOIN business_orders b ON b.order_id=o.id
                WHERE o.paid_at>=now()-interval '30 days' AND o.status IN ('paid','refunded')
                  AND o.provider<>'free' AND NOT coalesce(c.is_test OR c.smoke,b.is_test,false)
             )
             SELECT
               coalesce((SELECT sum(CASE WHEN p.status='refunded' THEN 0 ELSE greatest(0,p.total_kopecks-
                 coalesce((SELECT sum(r.amount_kopecks) FROM cloudpayments_refunds r WHERE r.order_id=p.id),0)) END)
                 FROM paid p),0)::bigint,
               (SELECT count(*) FROM paid),
               coalesce((SELECT sum(g.free) FROM payout_funding_groups g
                 JOIN payout_sale_balances v ON v.item_id=g.item_id JOIN payout_policy p ON p.singleton
                 JOIN seller_profiles sp ON sp.user_id=v.seller_id
                 JOIN LATERAL (SELECT inn,usable_after FROM payout_recipient_versions WHERE seller_id=v.seller_id ORDER BY id DESC LIMIT 1) k ON true
                 WHERE v.paid_at>=p.starts_at AND g.group_free>=p.min_business AND NOT payout_seller_blocked(v.seller_id)
                   AND sp.verified_at IS NOT NULL AND sp.payout_state='ready' AND k.inn=sp.inn AND k.usable_after<=now()),0)::bigint,
               (SELECT count(*) FROM modules WHERE status='pending_review'),
               (SELECT count(*) FROM modules WHERE status='pending_review'
                  AND coalesce(sla_submitted_at, updated_at) <= now() - make_interval(hours => greatest(1, least(168, coalesce((SELECT (value->>'target_hours')::int FROM site_settings WHERE key='module_moderation_sla'), 24))))),
               (SELECT count(*) FROM module_releases WHERE release_status='quarantined'),
               (SELECT count(*) FROM module_releases WHERE security_scan_status='blocked'),
               (SELECT count(*) FROM author_applications a JOIN users u ON u.id=a.user_id WHERE a.status='pending' AND u.seller_status='pending' AND NOT u.is_anonymized),
               (SELECT count(*) FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
                 WHERE NOT p.is_test AND o.paid_at<now()-interval '10 minutes' AND o.fiscal_receipt_status IN ('submitted','refund_submitted')),
               (SELECT count(*) FROM payout_instruction_status WHERE state IN ('reserved','exported','submitted','unknown')),
               (SELECT count(*) FROM conversations c LEFT JOIN staff_conversation_reads r ON r.conversation_id=c.id AND r.staff_id=$1
                 WHERE EXISTS(SELECT FROM direct_messages m WHERE m.conversation_id=c.id
                   AND m.sender_id IN(c.buyer_id,c.seller_id) AND (r.message_id IS NULL OR m.id>r.message_id))),
               (SELECT to_char(max(as_of) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM payout_bank_statements)",
        )
        .bind(actor.user_id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let events_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT label, to_char(at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),href FROM (
              (SELECT 'Оплачен заказ'::text AS label, o.paid_at AS at, '/admin/payments'::text AS href
               FROM orders o LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
               LEFT JOIN business_orders b ON b.order_id=o.id
               WHERE o.paid_at IS NOT NULL AND o.provider<>'free' AND NOT coalesce(c.is_test OR c.smoke,b.is_test,false)
               ORDER BY o.paid_at DESC LIMIT 8)
              UNION ALL (SELECT 'Модуль на модерации: '||title,updated_at,'/admin/modules/'||id::text||'/manage'
               FROM modules WHERE status='pending_review' ORDER BY updated_at DESC LIMIT 8)
              UNION ALL (SELECT 'Подана заявка автора',submitted_at,'/admin/authors/applications'
               FROM author_applications ORDER BY submitted_at DESC LIMIT 8)
              UNION ALL (SELECT title,created_at,target FROM payout_owner_notices WHERE $1
               ORDER BY created_at DESC LIMIT 8)
            ) events ORDER BY at DESC LIMIT 8",
        )
        .bind(actor.user_id == super::admin_access::OWNER)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let (
        (
            sales,
            orders,
            payable,
            pending_modules,
            sla_breached_modules,
            quarantined_releases,
            scan_blocked_releases,
            applications,
            receipts,
            pending_payouts,
            unread,
            bank_at,
        ),
        events,
        health,
    ) = tokio::try_join!(kpi_fut, events_fut, crate::monitor::admin::badge(&state, &actor))?;
    Ok(HtmlTemplate(AdminTemplate {
        health, sales: miropencart_templates::Kopecks(sales), orders,
        payable: miropencart_templates::Kopecks(payable), pending_modules, sla_breached_modules, quarantined_releases, scan_blocked_releases, applications, receipts, pending_payouts,
        unread, bank_at, events,
        acquiring_ready: super::cloud_checkout::available(&state),
    }))
}

pub async fn settings(
    State(state): State<AppState>,
    Query(query): Query<DashboardQuery>,
) -> Result<impl IntoResponse, AppError> {
    let seller_mode = sqlx::query_scalar(
        "SELECT coalesce(value->>'seller_registration_mode', 'manual_approval')
         FROM site_settings WHERE key = 'marketplace'",
    ).fetch_one(&state.db).await?;
    Ok(HtmlTemplate(miropencart_templates::AdminGeneralSettings {
        seller_mode,
        saved: query.saved,
        screenshot_saved: query.screenshot_saved,
        screenshot: screenshot_settings(&state).await?,
    }))
}

pub(super) async fn search_settings(state: &AppState, saved: bool) -> Result<miropencart_templates::AdminSearchSettings,AppError> {
    let key_fut = async { crate::services::indexnow::key(state).await.map_err(AppError::from) };
    let paused_fut = async {
        crate::services::site_flags::enabled(&state.db, "indexnow_paused")
            .await
            .map_err(AppError::from)
    };
    let stats_fut = async {
        sqlx::query_as::<_, (i64, Option<String>, Option<String>)>(
            "SELECT (SELECT count(*) FROM public_indexnow_jobs),
                (SELECT to_char(max(last_accepted_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM public_indexnow_status),
                (SELECT last_error FROM public_indexnow_jobs WHERE last_error IS NOT NULL ORDER BY due_at DESC LIMIT 1)",
        )
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let alice_fut = async {
        crate::services::site_flags::enabled(&state.db, "yandex_alice")
            .await
            .map_err(AppError::from)
    };
    let (key, paused, (queue, last_accepted, last_error), alice) =
        tokio::try_join!(key_fut, paused_fut, stats_fut, alice_fut)?;
    let indexnow = key.is_some() && !paused;
    Ok(miropencart_templates::AdminSearchSettings {
        alice,
        indexnow,
        queue,
        last_accepted,
        last_error,
        saved,
        webhook: format!(
            "{}/webhooks/yandex-alice",
            state.config.primary_origin.as_str().trim_end_matches('/')
        ),
    })
}

#[derive(Deserialize)]
pub struct SearchForm {
    alice: Option<String>,
    indexnow: Option<String>,
}

pub async fn save_search(
    State(state): State<AppState>,
    Extension(actor): Extension<super::auth::AdminSession>,
    headers: axum::http::HeaderMap,
    Form(form): Form<SearchForm>,
) -> Result<axum::response::Response, AppError> {
    if actor.user_id!=super::admin_access::OWNER {return Err(AppError::Forbidden);}
    let mut tx = state.db.begin().await?;
    let indexnow = form.indexnow.as_deref()==Some("on");
    if indexnow {
        sqlx::query("INSERT INTO site_settings(key,value) VALUES ('indexnow_public_key',to_jsonb($1::text))
            ON CONFLICT(key) DO NOTHING")
            .bind(uuid::Uuid::new_v4().simple().to_string()).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO site_settings(key,value) VALUES ('yandex_alice',to_jsonb($1::bool)),
            ('indexnow_paused',to_jsonb($2::bool))
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=now()")
        .bind(form.alice.as_deref()==Some("on")).bind(!indexnow).execute(&mut *tx).await?;
    tx.commit().await?;
    if headers.get("hx-request").is_some_and(|v| v=="true") {
        return Ok(HtmlTemplate(search_settings(&state,true).await?).into_response());
    }
    Ok(Redirect::to("/admin/promotion/search#search-settings").into_response())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ConsentQuery { q: String, page: u32 }

pub async fn agreements_consents(
    State(state): State<AppState>,
    Query(query): Query<ConsentQuery>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, AppError> {
    let q: String = query.q.trim().chars().take(80).collect();
    let page = query.page.clamp(1,10000);
    let q_like = format!(
        "%{}%",
        q.to_lowercase()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT doc_type,doc_version,to_char(accepted_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
         FROM user_consents WHERE $1='' OR lower(doc_type) LIKE $2 ESCAPE '\\' OR lower(doc_version) LIKE $2 ESCAPE '\\'
         ORDER BY accepted_at DESC,id DESC LIMIT 31 OFFSET $3",
    ).bind(&q).bind(&q_like).bind(i64::from(page-1)*30).fetch_all(&state.db).await?;
    let more = rows.len()>30;
    rows.truncate(30);
    let consent_rows = rows.into_iter()
        .map(|(document, version, accepted_at)| ConsentView { document, version, accepted_at }).collect();
    let filters = url::form_urlencoded::Serializer::new(String::new()).append_pair("q",&q).finish();
    let base = "/admin/esignature/settings/consents";
    let view = miropencart_templates::ConsentResults {
        consent_rows,
        previous: (page>1).then(||format!("{base}?{filters}&page={}",page-1)),
        next: more.then(||format!("{base}?{filters}&page={}",page+1)),
        q,
    };
    if headers.get("hx-request").is_some_and(|v| v=="true")
        && !headers.get("hx-history-restore-request").is_some_and(|v| v=="true") {
        return Ok(HtmlTemplate(view).into_response());
    }
    Ok(HtmlTemplate(miropencart_templates::AdminConsents { view }).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SellerMode {
    ManualApproval,
    AutoApprove,
}

#[derive(Deserialize)]
pub struct SellerModeForm {
    mode: SellerMode,
}

pub async fn toggle_seller_mode(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Form(form): Form<SellerModeForm>,
) -> Result<axum::response::Response, AppError> {
    let mode = match form.mode {
        SellerMode::ManualApproval => "manual_approval",
        SellerMode::AutoApprove => "auto_approve",
    };
    sqlx::query(
        "UPDATE site_settings
         SET value = jsonb_set(value, '{seller_registration_mode}', to_jsonb($1::text)), updated_at = now()
         WHERE key = 'marketplace'",
    )
    .bind(mode)
    .execute(&state.db)
    .await?;
    if headers.get("hx-request").is_some_and(|v| v=="true") {
        return Ok(axum::response::Html(r##"<hx-partial hx-swap="innerHTML" hx-target="#seller-mode-note">Режим сохранён.</hx-partial>"##).into_response());
    }
    Ok(Redirect::to("/admin/settings?saved=true").into_response())
}

pub async fn consents_journal(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, AppError> {
    Ok(Json(load_consents(&state).await?))
}

async fn load_consents(state: &AppState) -> sqlx::Result<Vec<(String, String, String)>> {
    sqlx::query_as(
        "SELECT doc_type, doc_version, to_char(accepted_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM user_consents
         ORDER BY accepted_at DESC LIMIT 100",
    )
    .fetch_all(&state.db)
    .await
}

use miropencart_templates::ScreenshotSettings;

pub(super) async fn screenshot_settings(state: &AppState) -> Result<ScreenshotSettings, AppError> {
    let value = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT value FROM site_settings WHERE key = 'dm_screenshot_avif'",
    )
    .fetch_optional(&state.db)
    .await?;
    Ok(value
        .and_then(|v| serde_json::from_value::<ScreenshotSettings>(v).ok())
        .filter(ScreenshotSettings::valid)
        .unwrap_or_default())
}

pub async fn save_screenshot_settings(
    State(state): State<AppState>,
    Extension(_actor): Extension<super::auth::AdminSession>,
    Form(settings): Form<ScreenshotSettings>,
) -> Result<Redirect, AppError> {
    if !settings.valid() {
        return Err(AppError::BadRequest("Проверьте качество, скорость и размер скриншота".into()));
    }
    sqlx::query(
        "INSERT INTO site_settings (key, value) VALUES ('dm_screenshot_avif', $1)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(sqlx::types::Json(settings))
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/admin/settings?screenshot_saved=true#screenshots"))
}

/// Lightweight actionable counts for sidebar navigation badges (Moka L1 10s zero-copy Bytes + PG19 partial indexes).
pub async fn nav_counts(
    State(state): State<AppState>,
    Extension(actor): Extension<super::auth::AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let db = state.db.clone();
    let uid = actor.user_id;
    let payload = state
        .cache
        .get_or_load_admin_nav_counts(uid, move || async move {
            let (
                pending_modules,
                pending_authors,
                unread_messages,
                ready_drafts,
                failed_autopublish,
                pending_newsletter,
                overdue_tickets,
                open_b2b,
            ): (i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
                "SELECT
                    (SELECT count(*) FROM modules WHERE status='pending_review'),
                    (SELECT count(*) FROM author_applications a JOIN users u ON u.id=a.user_id
                     WHERE a.status='pending' AND u.seller_status='pending' AND NOT u.is_anonymized),
                    (SELECT count(*) FROM conversations c
                     LEFT JOIN staff_conversation_reads r ON r.conversation_id=c.id AND r.staff_id=$1
                     WHERE EXISTS(SELECT FROM direct_messages m WHERE m.conversation_id=c.id
                       AND m.sender_id IN (c.buyer_id, c.seller_id)
                       AND (r.message_id IS NULL OR m.id > r.message_id))),
                    (SELECT count(*) FROM ai_blog_drafts WHERE author_id=$1 AND status='ready'),
                    (SELECT count(*) FROM autopublish_outbox
                     WHERE status='failed' AND updated_at >= now() - interval '7 days'),
                    (SELECT count(*) FROM newsletter_issues
                     WHERE status IN ('draft', 'sending')),
                    (SELECT count(*) FROM order_support_tickets
                     WHERE status = 'escalated' OR (status IN ('open', 'waiting_author') AND sla_due_at < now())),
                    (SELECT count(*) FROM b2b_invoices
                     WHERE status = 'issued')",
            )
            .bind(uid)
            .fetch_one(&db)
            .await?;
            let bytes = serde_json::to_vec(&serde_json::json!({
                "/admin/modules": pending_modules,
                "/admin/authors/applications": pending_authors,
                "/admin/messages": unread_messages,
                "/admin/blog": ready_drafts,
                "/admin/autopublish": failed_autopublish,
                "/admin/newsletter": pending_newsletter,
                "/admin/tickets": overdue_tickets,
                "/admin/b2b": open_b2b,
            }))
            .map(bytes::Bytes::from)
            .map_err(|e| AppError::Internal(e.into()))?;
            Ok(bytes)
        })
        .await?;
    Ok(super::visitor::no_store((
        [(axum::http::header::CONTENT_TYPE, "application/json; charset=utf-8")],
        payload,
    )))
}
