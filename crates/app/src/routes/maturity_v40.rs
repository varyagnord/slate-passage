//! Patch v40 Routes — Maturity Suite for Clients, Authors & Admins:
//! - Public `/status`, `/bundles`, `POST /api/v1/promos/quote`
//! - Client `/account/b2b-invoices` (+ print + PDF), `/account/tickets` (48h SLA), `/account/updates`
//! - Author `/seller/partner`, `/seller/promos`, `/seller/tickets`, `/seller/releases`
//! - Admin `/admin/ops` (+ SSE stream + Read-Only maintenance), `/admin/b2b`, `/admin/promos`,
//!   `/admin/tickets`, `/admin/audit` (+ formula-safe CSV export)

use std::{collections::HashMap, convert::Infallible};

use axum::{
    Extension, Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{
        Html, IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use miropencart_templates::{
    AccountB2bInvoicesTemplate, AccountTicketsTemplate, AccountUpdatesTemplate, AdminAuditTemplate,
    AdminB2bTemplate, AdminOpsTemplate, AdminPromosTemplate, AdminTicketsTemplate, AuditEventRow,
    B2bInvoiceRow, BackupRestoreRow, BundleCardView, BundleItemView, BundlesIndexTemplate,
    OpsAlertRow, PartnerLedgerRow, PromoCodeRow, PublicStatusTemplate, ReleaseAlertRow,
    SellerPartnerTemplate, SellerPromosTemplate, SellerReleaseRow, SellerReleasesTemplate,
    SellerTicketsTemplate, SimpleOption, SupportMessageRow, SupportTicketRow,
    TicketThreadTemplate,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    customer, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{commerce_plus, mail, ops, support_sla},
    state::AppState,
};

fn fmt_rub(kopecks: i64) -> String {
    let sign = if kopecks < 0 { "-" } else { "" };
    let abs = kopecks.abs();
    let rub = abs / 100;
    let kop = abs % 100;
    format!("{sign}{rub},{kop:02} ₽")
}

fn invoice_status_label(s: &str) -> &'static str {
    match s {
        "issued" => "Выставлен",
        "paid" => "Оплачен",
        "expired" => "Истёк",
        "cancelled" => "Отменён",
        _ => "Выставлен",
    }
}

fn upd_label(s: &str) -> &'static str {
    match s {
        "not_needed" => "Не требуется",
        "pending" => "Готовится УПД",
        "sent_diadoc" => "Отправлен в Диадок",
        "signed" => "Подписан",
        _ => "Не требуется",
    }
}

fn release_kind_label(k: &str) -> &'static str {
    match k {
        "security" => "Безопасность",
        "compatibility" => "Совместимость",
        "bugfix" => "Исправление ошибок",
        _ => "Новые функции",
    }
}

fn role_label(r: &str) -> &'static str {
    match r {
        "buyer" => "Покупатель",
        "seller" => "Автор модуля",
        "staff" => "Поддержка площадки",
        _ => "Система",
    }
}

async fn require_customer(state: &AppState, headers: &HeaderMap) -> Result<customer::Customer, AppError> {
    customer::current(state, headers)
        .await?
        .ok_or(AppError::Unauthorized)
}

/// Loads enabled bundles and their items in exactly 2 queries (zero N+1) using `ANY($1::uuid[])`.
async fn load_bundles_view(state: &AppState) -> Result<Vec<BundleCardView>, AppError> {
    let bundles: Vec<(Uuid, String, String, String, i16)> = sqlx::query_as(
        "SELECT id, slug, title, summary, discount_percent
         FROM module_bundles
         WHERE enabled
         ORDER BY is_featured DESC, created_at DESC
         LIMIT 24",
    )
    .fetch_all(&state.db)
    .await?;
    if bundles.is_empty() {
        return Ok(Vec::new());
    }
    let bundle_ids: Vec<Uuid> = bundles.iter().map(|b| b.0).collect();
    let item_rows: Vec<(Uuid, Uuid, String, String, i64)> = sqlx::query_as(
        "SELECT bi.bundle_id, m.id, m.slug, m.title, m.price_kopecks
         FROM module_bundle_items bi
         JOIN modules m ON m.id = bi.module_id
         WHERE bi.bundle_id = ANY($1) AND m.status = 'published' AND NOT m.is_demo
         ORDER BY bi.bundle_id, bi.sort_order ASC, m.title ASC",
    )
    .bind(&bundle_ids)
    .fetch_all(&state.db)
    .await?;

    let mut grouped: HashMap<Uuid, (i64, Vec<BundleItemView>)> = HashMap::with_capacity(bundles.len());
    for (bid, mid, mslug, mtitle, price) in item_rows {
        let entry = grouped.entry(bid).or_insert_with(|| (0, Vec::new()));
        entry.0 += price;
        entry.1.push(BundleItemView {
            module_id: mid.to_string(),
            slug: mslug,
            title: mtitle,
            price_rub: fmt_rub(price),
        });
    }

    let mut out = Vec::with_capacity(bundles.len());
    for (bid, slug, title, summary, disc) in bundles {
        let (raw_sum, items) = grouped.remove(&bid).unwrap_or_default();
        let (savings, final_price) = commerce_plus::bundle_pricing_kopecks(raw_sum, disc);
        out.push(BundleCardView {
            id: bid.to_string(),
            slug,
            title,
            summary,
            discount_percent: disc,
            items,
            raw_total_rub: fmt_rub(raw_sum),
            final_total_rub: fmt_rub(final_price),
            savings_rub: fmt_rub(savings),
        });
    }
    Ok(out)
}

/// Moka L1 cached bundle list invalidated instantaneously by `catalog_epoch`.
async fn load_bundles_view_cached(state: &AppState) -> Result<Vec<BundleCardView>, AppError> {
    let key = format!("bundles:public:{}", state.cache.catalog_epoch());
    let st = state.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<BundleCardView>, _, _>(
            key,
            |v| (v.len() * 512 + 128).min(u32::MAX as usize) as u32,
            move || async move { load_bundles_view(&st).await },
        )
        .await?;
    Ok((*cached).clone())
}

// ============================================================================
// 1. Public Routes: /status, /bundles, POST /api/v1/promos/quote
// ============================================================================

pub async fn public_status(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let probe = ops::get_health_snapshot_cached(&state).await;
    Ok(visitor::no_store(HtmlTemplate(PublicStatusTemplate {
        lang,
        overall: probe.overall_status().to_owned(),
        db_ok: probe.db_ok,
        read_only_mode: probe.read_only_mode,
        db_latency_ms: probe.db_latency_ms,
        last_backup_status: probe.last_backup_status,
        last_backup_at: probe.last_backup_at,
        last_restore_status: probe.last_restore_check_status,
        last_restore_at: probe.last_restore_check_at,
    }))
    .into_response())
}

pub async fn bundles_index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let mut bundles = load_bundles_view_cached(&state).await?;
    bundles.retain(|b| b.items.len() >= 2);
    Ok(HtmlTemplate(BundlesIndexTemplate { lang, bundles }).into_response())
}

#[derive(Deserialize)]
pub struct PromoQuoteRequest {
    code: String,
    amount_kopecks: i64,
    #[serde(default)]
    module_id: Option<Uuid>,
}

pub async fn quote_promo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PromoQuoteRequest>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let Some(code) = commerce_plus::normalize_promo_code(&req.code) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": "Некорректный формат промокода." })),
        )
            .into_response());
    };
    let amount = req.amount_kopecks.clamp(0, 500_000_000);
    let row: Option<(String, Option<Uuid>, i16, i64, Option<i32>, i32)> = sqlx::query_as(
        "SELECT scope_kind, module_id, discount_percent, min_order_kopecks, max_uses, used_count
         FROM platform_promo_codes
         WHERE code = $1
           AND enabled
           AND starts_at <= now()
           AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(&code)
    .fetch_optional(&state.db)
    .await?;

    let Some((scope, target_mod, disc, min_order, max_uses, used)) = row else {
        return Ok(Json(json!({ "ok": false, "message": "Промокод не найден или истёк." })).into_response());
    };
    if max_uses.is_some_and(|m| used >= m) {
        return Ok(Json(json!({ "ok": false, "message": "Лимит активаций промокода исчерпан." })).into_response());
    }
    if amount < min_order {
        return Ok(Json(json!({
            "ok": false,
            "message": format!("Минимальная сумма заказа для промокода: {}.", fmt_rub(min_order))
        }))
        .into_response());
    }
    if scope == "module" && target_mod != req.module_id {
        return Ok(Json(json!({ "ok": false, "message": "Промокод действует только на другой модуль." })).into_response());
    }
    let discount_kopecks = commerce_plus::promo_discount_kopecks(amount, disc);
    let final_kopecks = (amount - discount_kopecks).max(0);
    Ok(Json(json!({
        "ok": true,
        "code": code,
        "discount_percent": disc,
        "discount_kopecks": discount_kopecks,
        "final_kopecks": final_kopecks,
        "message": format!("Скидка {disc}% применена (−{}).", fmt_rub(discount_kopecks))
    }))
    .into_response())
}

// ============================================================================
// 2. Client Account: B2B Invoices, Support Tickets (48h SLA), Release Updates
// ============================================================================

async fn load_buyer_invoices(state: &AppState, buyer_id: Uuid) -> Result<Vec<B2bInvoiceRow>, AppError> {
    let rows = sqlx::query_as::<_, (Uuid, String, String, String, String, i64, String, String, String, String, String, String, String, String)>(
        "SELECT id, invoice_number, company_name, inn, kpp, amount_kopecks, vat_mode,
                status, upd_status, payment_purpose, bank_source,
                to_char(due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                coalesce(to_char(paid_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '—'),
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM b2b_invoices
         WHERE buyer_id = $1
         ORDER BY created_at DESC
         LIMIT 50",
    )
    .bind(buyer_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| B2bInvoiceRow {
            id: r.0.to_string(),
            invoice_number: r.1,
            company_name: r.2,
            inn: r.3,
            kpp: r.4,
            amount_rub: fmt_rub(r.5),
            vat_label: if r.6 == "no_vat" { "Без НДС".into() } else { r.6 },
            status_label: invoice_status_label(&r.7).into(),
            status: r.7,
            upd_label: upd_label(&r.8).into(),
            upd_status: r.8,
            payment_purpose: r.9,
            bank_source: r.10,
            due_at: r.11,
            paid_at: r.12,
            created_at: r.13,
        })
        .collect())
}

#[derive(Deserialize)]
pub struct FlashQuery {
    #[serde(default)]
    flash: Option<String>,
    #[serde(default)]
    q: String,
}

pub async fn account_b2b_invoices(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let invoices = load_buyer_invoices(&state, user.id).await?;
    Ok(visitor::no_store(HtmlTemplate(AccountB2bInvoicesTemplate {
        lang,
        invoices,
        flash: q.flash.unwrap_or_default(),
        error_msg: String::new(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct CreateB2bInvoiceForm {
    company_name: String,
    inn: String,
    #[serde(default)]
    kpp: String,
    #[serde(default)]
    ogrn: String,
    #[serde(default)]
    legal_address: String,
    contact_email: String,
    amount_rub: String,
    #[serde(default)]
    purpose_note: String,
    #[serde(default)]
    order_id: String,
}

pub async fn create_b2b_invoice(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(f): Form<CreateB2bInvoiceForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;

    let err_render = |msg: &str, invoices: Vec<B2bInvoiceRow>| {
        visitor::no_store(HtmlTemplate(AccountB2bInvoicesTemplate {
            lang: lang.clone(),
            invoices,
            flash: String::new(),
            error_msg: msg.to_owned(),
        }))
        .into_response()
    };

    let Some(inn) = commerce_plus::validate_inn(&f.inn) else {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("Проверьте ИНН: неверная длина или контрольная цифра.", invoices));
    };
    let company: String = f.company_name.trim().chars().take(200).collect();
    if company.chars().count() < 2 {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("Укажите наименование организации или ИП.", invoices));
    }
    let Some(email) = mail::email_address(&f.contact_email) else {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("Укажите корректный e-mail бухгалтерии для счёта и УПД.", invoices));
    };
    let kpp = f.kpp.trim();
    if !kpp.is_empty() && !(kpp.len() == 9 && kpp.bytes().all(|b| b.is_ascii_digit())) {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("КПП должен содержать 9 цифр (для ИП оставьте поле пустым).", invoices));
    }
    let ogrn = f.ogrn.trim();
    if !ogrn.is_empty() && !((ogrn.len() == 13 || ogrn.len() == 15) && ogrn.bytes().all(|b| b.is_ascii_digit())) {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("ОГРН должен содержать 13 цифр (или 15 для ОГРНИП).", invoices));
    }
    let clean_rub = f.amount_rub.trim().replace(' ', "").replace(',', ".");
    let amount_kopecks: i64 = match crate::services::payouts::nonnegative_rubles(&clean_rub) {
        Some(v @ 10_000..=1_000_000_000) => v,
        _ => {
            let invoices = load_buyer_invoices(&state, user.id).await?;
            return Ok(err_render("Укажите сумму счёта от 100 до 10 000 000 ₽.", invoices));
        }
    };

    let seq: i64 = sqlx::query_scalar("SELECT nextval('b2b_invoice_number_seq')")
        .fetch_one(&state.db)
        .await?;
    let invoice_number = format!("MOC-2026-{seq}");
    let note: String = f.purpose_note.trim().chars().take(80).collect();
    let purpose = if note.is_empty() {
        format!("Оплата по счёту {invoice_number} за лицензии ПО Мир OpenCart. Без НДС.")
    } else {
        format!("Оплата по счёту {invoice_number} ({note}). Без НДС.")
    };
    let legal_addr: String = f.legal_address.trim().chars().take(400).collect();
    let linked_order: Option<Uuid> = match Uuid::parse_str(f.order_id.trim()).ok() {
        Some(oid) => sqlx::query_scalar("SELECT id FROM orders WHERE id = $1 AND buyer_id = $2 AND total_kopecks=$3 AND status='pending'")
            .bind(oid)
            .bind(user.id)
            .bind(amount_kopecks)
            .fetch_optional(&state.db)
            .await?,
        None => None,
    };

    if !f.order_id.trim().is_empty() && linked_order.is_none() {
        let invoices = load_buyer_invoices(&state, user.id).await?;
        return Ok(err_render("Проверьте номер, статус и сумму заказа.", invoices));
    }
    sqlx::query(
        "INSERT INTO b2b_invoices
            (invoice_number, order_id, buyer_id, company_name, inn, kpp, ogrn, legal_address, contact_email, amount_kopecks, payment_purpose)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&invoice_number)
    .bind(linked_order)
    .bind(user.id)
    .bind(&company)
    .bind(&inn)
    .bind(kpp)
    .bind(ogrn)
    .bind(&legal_addr)
    .bind(&email)
    .bind(amount_kopecks)
    .bind(&purpose)
    .execute(&state.db)
    .await?;

    Ok(Redirect::to(&format!("/account/b2b-invoices?flash=created_{invoice_number}")).into_response())
}

pub async fn print_b2b_invoice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let row = sqlx::query_as::<_, (String, String, String, String, String, i64, String, String, String)>(
        "SELECT invoice_number, company_name, inn, kpp, legal_address, amount_kopecks,
                payment_purpose, to_char(due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM b2b_invoices
         WHERE id = $1 AND buyer_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let e = commerce_plus::escape_html;
    let sup = commerce_plus::supplier_requisites_from_env();
    let html = format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\"><title>Счёт {}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:780px;margin:28px auto;padding:24px;color:#111}}\
         table{{width:100%;border-collapse:collapse;margin-top:16px}}th,td{{border:1px solid #d1d5db;padding:8px 10px;text-align:left}}\
         .noprint{{margin-bottom:16px}}@media print{{.noprint{{display:none}}}}</style></head><body>\
         <div class=\"noprint\"><button onclick=\"window.print()\">Печать / Сохранить как PDF</button></div>\
         <div style=\"border:1px solid #cbd5e1;padding:12px;margin-bottom:16px;font-size:13px;line-height:1.45\">         <strong>Получатель:</strong> {} · ИНН {} · КПП {} · ОГРН {}<br>         <strong>Банк получателя:</strong> {} · БИК {}<br>         <strong>Р/с:</strong> {} · <strong>К/с:</strong> {}<br>         <strong>Адрес:</strong> {}</div>         <h1>Счёт на оплату № {} от {}</h1>\
         <p><strong>Плательщик:</strong> {} (ИНН {}{})<br>{}</p>\
         <table><thead><tr><th>№</th><th>Наименование</th><th>Сумма</th></tr></thead>\
         <tbody><tr><td>1</td><td>{}</td><td><strong>{}</strong></td></tr></tbody></table>\
         <p style=\"margin-top:16px\"><strong>Назначение платежа:</strong> {}</p>\
         <p style=\"font-size:13px;color:#4b5563\">Оплатить до {}. После поступления оплаты в банковскую выписку лицензии активируются автоматически.</p>\
         </body></html>",
        e(&row.0),
        e(&sup.name),
        e(&sup.inn),
        e(&sup.kpp),
        e(&sup.ogrn),
        e(&sup.bank_name),
        e(&sup.bik),
        e(&sup.account),
        e(&sup.corr_account),
        e(&sup.address),
        e(&row.0),
        e(&row.8),
        e(&row.1),
        e(&row.2),
        if row.3.is_empty() { String::new() } else { format!(", КПП {}", e(&row.3)) },
        e(&row.4),
        e(&row.6),
        fmt_rub(row.5),
        e(&row.6),
        e(&row.7),
    );
    Ok(visitor::no_store(Html(html)).into_response())
}

pub async fn download_b2b_invoice_pdf(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let row = sqlx::query_as::<_, (String, String, i64, String, String)>(
        "SELECT invoice_number, inn, amount_kopecks, payment_purpose,
                to_char(due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM b2b_invoices
         WHERE id = $1 AND buyer_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let bytes = commerce_plus::render_minimal_invoice_pdf(&row.0, &row.1, row.2, &row.3, &row.4);
    let mut res = Response::new(axum::body::Body::from(bytes));
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("application/pdf"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{}.pdf\"", row.0)) {
        res.headers_mut().insert("content-disposition", cd);
    }
    res.headers_mut().insert(
        "cache-control",
        HeaderValue::from_static("private, no-store"),
    );
    Ok(res)
}

// ============================================================================
// 3. Support Tickets (48h SLA) — Client / Author / Admin
// ============================================================================

fn map_ticket_row(
    r: (Uuid, String, String, String, String, String, String, String, String, bool, String),
) -> SupportTicketRow {
    SupportTicketRow {
        id: r.0.to_string(),
        ticket_number: r.1,
        subject: r.2,
        category_label: support_sla::category_label(&r.3).into(),
        status_label: support_sla::status_label(&r.4).into(),
        status: r.4,
        priority: r.5,
        module_title: r.6,
        cms_context: r.7,
        sla_due_at: r.8,
        is_overdue: r.9,
        last_message_at: r.10,
    }
}

pub async fn account_tickets(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let tickets_raw = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, String, String, bool, String)>(
        "SELECT t.id, t.ticket_number, t.subject, t.category, t.status, t.priority,
                coalesce(m.title, 'Общий вопрос'), t.cms_context,
                to_char(t.sla_due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                (t.status IN ('open','waiting_author') AND t.sla_due_at < now()),
                to_char(t.last_message_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM order_support_tickets t
         LEFT JOIN modules m ON m.id = t.module_id
         WHERE t.buyer_id = $1
         ORDER BY t.last_message_at DESC
         LIMIT 60",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let orders_raw: Vec<(String, String)> = sqlx::query_as(
        "SELECT o.id::text || '/' || i.id::text, m.title || ' · ' ||
                to_char(o.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY') || ' · ' || right(o.id::text,6)
         FROM orders o JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
         WHERE o.buyer_id=$1 ORDER BY o.created_at DESC,o.id,i.id LIMIT 100",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let stores_raw: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, title || ' (' || cms_family || ' ' || cms_version || ')'
         FROM customer_stores
         WHERE user_id = $1
         ORDER BY updated_at DESC
         LIMIT 20",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    Ok(visitor::no_store(HtmlTemplate(AccountTicketsTemplate {
        lang,
        tickets: tickets_raw.into_iter().map(map_ticket_row).collect(),
        orders: orders_raw.into_iter().map(|(id, label)| SimpleOption { id: id.to_string(), label }).collect(),
        stores: stores_raw.into_iter().map(|(id, label)| SimpleOption { id: id.to_string(), label }).collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct CreateTicketForm {
    #[serde(default)]
    order_id: String,
    #[serde(default)]
    store_id: String,
    #[serde(default)]
    category: String,
    subject: String,
    message: String,
}

pub async fn create_account_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<CreateTicketForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let subject: String = f.subject.trim().chars().take(160).collect();
    let body: String = f.message.trim().chars().take(8000).collect();
    if subject.chars().count() < 3 || body.is_empty() {
        return Err(AppError::BadRequest(
            "Заполните тему и описание вопроса.".into(),
        ));
    }
    let category = support_sla::valid_category(&f.category);

    // A cart may contain several authors. Never share a question with the first
    // arbitrary seller. Legacy order-only links work for unambiguous purchases.
    let (order_id, module_id, seller_id) = if f.order_id.trim().is_empty() {
        (None, None, None)
    } else {
        let selection = f.order_id.trim();
        let (order, item) = selection
            .split_once('/')
            .map_or((selection, None), |(o, i)| (o, Some(i)));
        let oid = Uuid::parse_str(order).map_err(|_| AppError::NotFound)?;
        let item = item
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|_| AppError::NotFound)?;
        let choices=sqlx::query_as::<_,(Uuid,Uuid)>(
            "SELECT DISTINCT i.module_id,i.seller_id FROM orders o JOIN order_items i ON i.order_id=o.id
             WHERE o.id=$1 AND o.buyer_id=$2 AND ($3::uuid IS NULL OR i.id=$3) LIMIT 2")
            .bind(oid).bind(user.id).bind(item).fetch_all(&state.db).await?;
        let [(module, seller)] = choices.as_slice() else {
            return Err(AppError::BadRequest(
                "Выберите модуль из своего заказа.".into(),
            ));
        };
        (Some(oid), Some(*module), Some(*seller))
    };

    let store_id = if f.store_id.trim().is_empty() {
        None
    } else {
        Some(Uuid::parse_str(f.store_id.trim()).map_err(|_| AppError::NotFound)?)
    };
    let cms_context: String = if let Some(sid) = store_id {
        sqlx::query_scalar(
            "SELECT cms_family || ' ' || cms_version || ' / PHP ' || php_version
             FROM customer_stores
             WHERE id = $1 AND user_id = $2",
        )
        .bind(sid)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?
    } else {
        String::new()
    };

    let ticket_number = format!(
        "TK-{}",
        &Uuid::new_v4().simple().to_string()[..16].to_ascii_uppercase()
    );
    let mut tx = state.db.begin().await?;
    let tid: Uuid = sqlx::query_scalar(
        "INSERT INTO order_support_tickets
            (ticket_number, order_id, module_id, store_id, buyer_id, seller_id, cms_context, category, subject)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id",
    )
    .bind(&ticket_number)
    .bind(order_id)
    .bind(module_id)
    .bind(store_id)
    .bind(user.id)
    .bind(seller_id)
    .bind(&cms_context)
    .bind(category)
    .bind(&subject)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO order_support_messages (ticket_id, author_id, author_role, body)
         VALUES ($1, $2, 'buyer', $3)",
    )
    .bind(tid)
    .bind(user.id)
    .bind(&body)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Redirect::to(&format!("/account/tickets/{tid}?flash=created")).into_response())
}

async fn load_ticket_thread(
    state: &AppState,
    ticket_id: Uuid,
    include_internal: bool,
) -> Result<(SupportTicketRow, Vec<SupportMessageRow>), AppError> {
    let t_raw = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, String, String, bool, String)>(
        "SELECT t.id, t.ticket_number, t.subject, t.category, t.status, t.priority,
                coalesce(m.title, 'Общий вопрос'),
                concat_ws(' · ',nullif(t.cms_context,''),CASE
                  WHEN a.support_until>now() THEN 'Поддержка до '||to_char(a.support_until AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК'
                  WHEN a.support_until IS NOT NULL THEN 'Срок поддержки истёк'
                  WHEN a.included_support=0 THEN 'Консультации не включены'
                  WHEN a.item IS NOT NULL THEN 'Поддержка по условиям заказа' END),
                to_char(t.sla_due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                (t.status IN ('open','waiting_author') AND t.sla_due_at < now()),
                to_char(t.last_message_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM order_support_tickets t
         LEFT JOIN modules m ON m.id = t.module_id
         LEFT JOIN LATERAL purchase_access(t.module_id,t.buyer_id) a ON true
         WHERE t.id = $1",
    )
    .bind(ticket_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)?;

    let msgs_raw = sqlx::query_as::<_, (String, String, bool, String)>(
        "SELECT author_role, body, is_internal,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM order_support_messages
         WHERE ticket_id = $1 AND ($2 OR NOT is_internal)
         ORDER BY created_at ASC",
    )
    .bind(ticket_id)
    .bind(include_internal)
    .fetch_all(&state.db)
    .await?;

    Ok((
        map_ticket_row(t_raw),
        msgs_raw
            .into_iter()
            .map(|(role, body, is_internal, created_at)| SupportMessageRow {
                author_role_label: role_label(&role).into(),
                author_role: role,
                body,
                is_internal,
                created_at,
            })
            .collect(),
    ))
}

pub async fn account_ticket_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT buyer_id FROM order_support_tickets WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    if owner != Some(user.id) {
        return Err(AppError::NotFound);
    }
    let (ticket, messages) = load_ticket_thread(&state, id, false).await?;
    Ok(visitor::no_store(HtmlTemplate(TicketThreadTemplate {
        lang,
        viewer_role: "buyer".into(),
        back_url: "/account/tickets".into(),
        reply_url: format!("/account/tickets/{id}/reply"),
        ticket,
        messages,
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct TicketReplyForm {
    body: String,
    #[serde(default)]
    is_internal: Option<String>,
    #[serde(default)]
    resolve: Option<String>,
}

pub async fn account_ticket_reply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(f): Form<TicketReplyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let body: String = f.body.trim().chars().take(8000).collect();
    if body.is_empty() {
        return Err(AppError::BadRequest("Введите текст ответа.".into()));
    }
    let mut tx = state.db.begin().await?;
    let owns: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM order_support_tickets WHERE id = $1 AND buyer_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?;
    if owns.is_none() {
        return Err(AppError::NotFound);
    }
    sqlx::query(
        "INSERT INTO order_support_messages (ticket_id, author_id, author_role, body)
         VALUES ($1, $2, 'buyer', $3)",
    )
    .bind(id)
    .bind(user.id)
    .bind(&body)
    .execute(&mut *tx)
    .await?;
    let next_status = if f.resolve.is_some() { "resolved" } else { "waiting_author" };
    sqlx::query(
        "UPDATE order_support_tickets
         SET status = $2,
             sla_due_at = CASE WHEN $2 = 'waiting_author' THEN now() + interval '48 hours' ELSE sla_due_at END,
             resolved_at = CASE WHEN $2 = 'resolved' THEN now() ELSE resolved_at END,
             last_message_at = now(),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next_status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    notify_ticket_counterparty(&state, id, "seller").await;
    Ok(Redirect::to(&format!("/account/tickets/{id}?flash=replied")).into_response())
}

// Buyer Release Update Alerts + Connector Feed JSON
pub async fn account_updates(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, String, String, String, String, String, bool, String)>(
        "SELECT a.id, a.release_id, m.slug, m.title, a.version, a.release_kind,
                r.changelog_md, array_to_string(r.php_compat, ', '), r.ocmod_check_status,
                (a.read_at IS NOT NULL),
                to_char(a.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM module_release_buyer_alerts a
         JOIN modules m ON m.id = a.module_id
         JOIN module_releases r ON r.id = a.release_id
         WHERE a.buyer_id = $1
         ORDER BY a.created_at DESC
         LIMIT 60",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let alerts = rows
        .into_iter()
        .map(|r| ReleaseAlertRow {
            id: r.0.to_string(),
            release_id: r.1.to_string(),
            module_slug: r.2,
            module_title: r.3,
            version: r.4,
            release_kind_label: release_kind_label(&r.5).into(),
            release_kind: r.5,
            changelog_md: r.6,
            php_compat: r.7,
            ocmod_check_status: r.8,
            is_read: r.9,
            created_at: r.10,
        })
        .collect();
    Ok(visitor::no_store(HtmlTemplate(AccountUpdatesTemplate { lang, alerts })).into_response())
}

pub async fn mark_update_read(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    sqlx::query(
        "UPDATE module_release_buyer_alerts
         SET read_at = coalesce(read_at, now())
         WHERE id = $1 AND buyer_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/account/updates").into_response())
}

pub async fn connector_updates_json(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT m.slug, a.version, a.release_kind, r.ocmod_check_status,
                to_char(a.created_at, 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
         FROM module_release_buyer_alerts a
         JOIN modules m ON m.id = a.module_id
         JOIN module_releases r ON r.id = a.release_id
         WHERE a.buyer_id = $1 AND a.read_at IS NULL
         ORDER BY a.created_at DESC
         LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(slug, ver, kind, check_status, at)| {
            json!({
                "module_slug": slug,
                "version": ver,
                "release_kind": kind,
                "ocmod_check": check_status,
                "created_at": at,
            })
        })
        .collect();
    Ok(visitor::no_store(Json(json!({ "updates": items }))).into_response())
}

// ============================================================================
// 4. Seller / Author Studio Routes: Partner, Promos, SLA Tickets, Releases
// ============================================================================

pub async fn seller_partner(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let profile: Option<(String, String, i16, i16, i64, i64, i32)> = sqlx::query_as(
        "SELECT referral_code, tier, commission_bps, client_discount_bps,
                balance_kopecks, total_earned_kopecks, total_referrals
         FROM studio_partner_profiles
         WHERE user_id = $1",
    )
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;

    let ledger_rows: Vec<(String, i64, String, String, String)> = sqlx::query_as(
        "SELECT entry_kind, amount_kopecks, status, note,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM studio_partner_ledger
         WHERE partner_user_id = $1
         ORDER BY created_at DESC
         LIMIT 50",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let (has, code, tier, cbps, dbps, bal, tot, refs) = profile.map_or(
        (false, String::new(), "standard".into(), 1000, 500, 0, 0, 0),
        |(c, t, cb, db, b, te, r)| (true, c, t, cb, db, b, te, r),
    );
    let referral_url = if has {
        format!("{}?ref={code}", state.config.primary_origin.as_str().trim_end_matches('/'))
    } else {
        String::new()
    };

    Ok(visitor::no_store(HtmlTemplate(SellerPartnerTemplate {
        lang,
        has_profile: has,
        referral_code: code,
        referral_url,
        tier,
        commission_pct: format!("{:.1}%", f64::from(cbps) / 100.0),
        client_discount_pct: format!("{:.1}%", f64::from(dbps) / 100.0),
        balance_rub: fmt_rub(bal),
        total_earned_rub: fmt_rub(tot),
        total_referrals: refs,
        ledger: ledger_rows
            .into_iter()
            .map(|(k, a, s, n, c)| PartnerLedgerRow {
                entry_kind: k,
                amount_rub: fmt_rub(a),
                status: s,
                note: n,
                created_at: c,
            })
            .collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct JoinPartnerForm {
    #[serde(default)]
    referral_code: String,
}

pub async fn seller_partner_join(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<JoinPartnerForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let code = commerce_plus::normalize_ref_code(&f.referral_code)
        .unwrap_or_else(|| format!("STUDIO{}", &user.id.simple().to_string()[..6].to_ascii_uppercase()));
    sqlx::query(
        "INSERT INTO studio_partner_profiles (user_id, referral_code)
         VALUES ($1, $2)
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(user.id)
    .bind(code)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/seller/partner?flash=joined").into_response())
}

pub async fn seller_promos(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let mods: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, title FROM modules WHERE seller_id = $1 ORDER BY title ASC LIMIT 100",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let promos_raw = sqlx::query_as::<_, (Uuid, String, String, i16, i32, Option<i32>, String, bool, String)>(
        "SELECT p.id, p.code, m.title, p.discount_percent, p.used_count, p.max_uses,
                coalesce(to_char(upper(p.active_period) AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'), 'Бессрочно'),
                p.enabled, p.note
         FROM module_promo_codes p
         JOIN modules m ON m.id = p.module_id
         WHERE m.seller_id = $1
         ORDER BY p.code ASC
         LIMIT 100",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    Ok(visitor::no_store(HtmlTemplate(SellerPromosTemplate {
        lang,
        modules: mods.into_iter().map(|(id, label)| SimpleOption { id: id.to_string(), label }).collect(),
        promos: promos_raw
            .into_iter()
            .map(|r| PromoCodeRow {
                id: r.0.to_string(),
                code: r.1,
                scope_label: r.2,
                discount_percent: r.3,
                used_count: r.4,
                max_uses_label: r.5.map_or_else(|| "∞".into(), |m| m.to_string()),
                expires_at: r.6,
                enabled: r.7,
                note: r.8,
            })
            .collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct CreateSellerPromoForm {
    module_id: Uuid,
    code: String,
    discount_percent: i16,
    #[serde(default)]
    max_uses: Option<i32>,
    #[serde(default)]
    days_valid: Option<i32>,
    #[serde(default)]
    note: String,
}

pub async fn create_seller_promo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<CreateSellerPromoForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let Some(code) = commerce_plus::normalize_promo_code(&f.code) else {
        return Err(AppError::BadRequest("Промокод: 3–32 символа (латиница, цифры, _ или -).".into()));
    };
    let owns: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM modules WHERE id = $1 AND seller_id = $2)",
    )
    .bind(f.module_id)
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;
    if !owns {
        return Err(AppError::Forbidden);
    }
    let disc = f.discount_percent.clamp(1, 70);
    let max_uses = f.max_uses.filter(|v| *v > 0);
    let days = f.days_valid.unwrap_or(30).clamp(1, 365);
    let note: String = f.note.trim().chars().take(160).collect();

    sqlx::query(
        "INSERT INTO module_promo_codes
            (module_id, code, discount_percent, active_period, max_uses, per_buyer, enabled, created_by, note)
         VALUES ($1, $2, $3, tstzrange(now(), now() + make_interval(days => $4)), $5, 1, true, $6, $7)",
    )
    .bind(f.module_id)
    .bind(code)
    .bind(disc)
    .bind(days)
    .bind(max_uses)
    .bind(user.id)
    .bind(note)
    .execute(&state.db)
    .await?;

    Ok(Redirect::to("/seller/promos?flash=created").into_response())
}

pub async fn toggle_seller_promo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    sqlx::query(
        "UPDATE module_promo_codes p
         SET enabled = NOT p.enabled
         FROM modules m
         WHERE p.id = $1 AND p.module_id = m.id AND m.seller_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    Ok(Redirect::to("/seller/promos?flash=toggled").into_response())
}

pub async fn seller_tickets(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let avg_mins: Option<i32> = sqlx::query_scalar("SELECT seller_avg_response_minutes($1)")
        .bind(user.id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(None);

    let rows = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, String, String, bool, String)>(
        "SELECT t.id, t.ticket_number, t.subject, t.category, t.status, t.priority,
                coalesce(m.title, 'Модуль'), t.cms_context,
                to_char(t.sla_due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                (t.status IN ('open','waiting_author') AND t.sla_due_at < now()),
                to_char(t.last_message_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM order_support_tickets t
         LEFT JOIN modules m ON m.id = t.module_id
         WHERE t.seller_id = $1
         ORDER BY (t.status IN ('waiting_author', 'escalated')) DESC, t.sla_due_at ASC
         LIMIT 80",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let overdue_count = rows.iter().filter(|r| r.9).count() as i64;
    Ok(visitor::no_store(HtmlTemplate(SellerTicketsTemplate {
        lang,
        avg_response_label: support_sla::format_response_time(avg_mins),
        tickets: rows.into_iter().map(map_ticket_row).collect(),
        overdue_count,
    }))
    .into_response())
}

pub async fn seller_ticket_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT seller_id FROM order_support_tickets WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .flatten();
    if owner != Some(user.id) {
        return Err(AppError::NotFound);
    }
    let (ticket, messages) = load_ticket_thread(&state, id, false).await?;
    Ok(visitor::no_store(HtmlTemplate(TicketThreadTemplate {
        lang,
        viewer_role: "seller".into(),
        back_url: "/seller/tickets".into(),
        reply_url: format!("/seller/tickets/{id}/reply"),
        ticket,
        messages,
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

pub async fn seller_ticket_reply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(f): Form<TicketReplyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let body: String = f.body.trim().chars().take(8000).collect();
    if body.is_empty() {
        return Err(AppError::BadRequest("Введите текст ответа.".into()));
    }
    let mut tx = state.db.begin().await?;
    let owns: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM order_support_tickets WHERE id = $1 AND seller_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?;
    if owns.is_none() {
        return Err(AppError::NotFound);
    }
    sqlx::query(
        "INSERT INTO order_support_messages (ticket_id, author_id, author_role, body)
         VALUES ($1, $2, 'seller', $3)",
    )
    .bind(id)
    .bind(user.id)
    .bind(&body)
    .execute(&mut *tx)
    .await?;
    let next_status = if f.resolve.is_some() { "resolved" } else { "waiting_customer" };
    sqlx::query(
        "UPDATE order_support_tickets
         SET status = $2,
             first_author_reply_at = coalesce(first_author_reply_at, now()),
             resolved_at = CASE WHEN $2 = 'resolved' THEN now() ELSE resolved_at END,
             last_message_at = now(),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next_status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    notify_ticket_counterparty(&state, id, "buyer").await;
    Ok(Redirect::to(&format!("/seller/tickets/{id}?flash=replied")).into_response())
}

pub async fn seller_releases(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let user = require_customer(&state, &headers).await?;
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, String, String, String, String, String)>(
        "SELECT r.id, r.module_id, m.title, r.version, r.release_kind, r.ocmod_check_status,
                array_to_string(r.php_compat, ', '),
                coalesce(to_char(r.notify_buyers_sent_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '—'),
                to_char(r.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM module_releases r
         JOIN modules m ON m.id = r.module_id
         WHERE m.seller_id = $1
         ORDER BY r.created_at DESC
         LIMIT 60",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    Ok(visitor::no_store(HtmlTemplate(SellerReleasesTemplate {
        lang,
        releases: rows
            .into_iter()
            .map(|r| SellerReleaseRow {
                id: r.0.to_string(),
                module_id: r.1.to_string(),
                module_title: r.2,
                version: r.3,
                release_kind_label: release_kind_label(&r.4).into(),
                release_kind: r.4,
                ocmod_check_status: r.5,
                php_compat: r.6,
                notified_at: r.7,
                created_at: r.8,
            })
            .collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct NotifyReleaseForm {
    #[serde(default)]
    release_kind: String,
    #[serde(default)]
    changelog_md: String,
}

pub async fn notify_release_buyers(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(release_id): Path<Uuid>,
    Form(f): Form<NotifyReleaseForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let user = require_customer(&state, &headers).await?;
    let kind = match f.release_kind.as_str() {
        "security" | "compatibility" | "bugfix" | "feature" => f.release_kind.as_str(),
        _ => "bugfix",
    };
    let changelog: String = f.changelog_md.trim().chars().take(8000).collect();

    let mut tx = state.db.begin().await?;
    let rel: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT r.module_id, r.version
         FROM module_releases r
         JOIN modules m ON m.id = r.module_id
         WHERE r.id = $1 AND m.seller_id = $2 AND m.status='published'
           AND r.release_status='approved' AND r.version=m.current_version
           AND r.ocmod_check_status IN ('ok','warn') AND r.notify_buyers_sent_at IS NULL
           AND (m.slug NOT IN ('strizh','strizh-lite') OR EXISTS(
             SELECT FROM release_candidates c JOIN lab_delivery_checks d ON d.candidate_id=c.id
             WHERE c.module_id=m.id AND c.version=r.version AND c.state='published' AND d.checked_revision=m.edit_revision))
         FOR UPDATE OF r,m",
    )
    .bind(release_id)
    .bind(user.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((module_id, version)) = rel else {
        return Err(AppError::NotFound);
    };
    sqlx::query(
        "UPDATE module_releases
         SET release_kind = $2,
             changelog_md = CASE WHEN $3 <> '' THEN $3 ELSE changelog_md END,
             notify_buyers_sent_at = now()
         WHERE id = $1",
    )
    .bind(release_id)
    .bind(kind)
    .bind(&changelog)
    .execute(&mut *tx)
    .await?;

    // Set-based fan-out to all distinct buyers of this module
    sqlx::query(
        "INSERT INTO module_release_buyer_alerts (release_id, module_id, buyer_id, release_kind, version, channel_inapp, channel_email)
         SELECT DISTINCT $1::uuid, $2::uuid, o.buyer_id, $3::text, $4::text, true, ($3 IN ('security', 'compatibility'))
         FROM order_items oi
         JOIN orders o ON o.id = oi.order_id
         WHERE oi.module_id = $2 AND o.status = 'paid' AND oi.refunded_by IS NULL
         ON CONFLICT (release_id, buyer_id) DO NOTHING",
    )
    .bind(release_id)
    .bind(module_id)
    .bind(kind)
    .bind(&version)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Redirect::to("/seller/releases?flash=notified").into_response())
}

// ============================================================================
// 5. Admin Consoles: Ops/Maintenance/SSE, B2B Match, Promos/Bundles, Tickets, Audit
// ============================================================================

pub async fn admin_ops(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let probe_fut = ops::get_health_snapshot_cached(&state);
    let alerts_fut = sqlx::query_as::<_, (String, String, String, String, String, bool)>(
        "SELECT alert_key, severity, title, detail,
                coalesce(to_char(last_notified_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '—'),
                (resolved_at IS NULL)
         FROM ops_alert_state
         ORDER BY (resolved_at IS NULL) DESC, updated_at DESC
         LIMIT 40",
    )
    .fetch_all(&state.db);
    let checks_fut = sqlx::query_as::<_, (String, String, i32, i32, i64, String, String)>(
        "SELECT backup_ref, status, duration_ms, tables_verified, rows_sample, error_detail,
                to_char(checked_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM ops_backup_restore_checks
         ORDER BY checked_at DESC
         LIMIT 20",
    )
    .fetch_all(&state.db);
    let (probe, alerts_res, checks_res) = tokio::join!(probe_fut, alerts_fut, checks_fut);
    let alerts_raw = alerts_res?;
    let checks_raw = checks_res?;
    Ok(visitor::no_store(HtmlTemplate(AdminOpsTemplate {
        lang,
        overall: probe.overall_status().to_owned(),
        db_ok: probe.db_ok,
        db_latency_ms: probe.db_latency_ms,
        read_only_mode: probe.read_only_mode,
        kkt_stuck_count: probe.kkt_stuck_count,
        failed_autopublish_7d: probe.failed_autopublish_7d,
        failed_newsletter_7d: probe.failed_newsletter_7d,
        overdue_tickets_count: probe.overdue_tickets_count,
        pending_b2b_invoices: probe.pending_b2b_invoices,
        last_backup_status: probe.last_backup_status,
        last_backup_at: probe.last_backup_at,
        last_restore_status: probe.last_restore_check_status,
        last_restore_at: probe.last_restore_check_at,
        alerts: alerts_raw
            .into_iter()
            .map(|r| OpsAlertRow {
                alert_key: r.0,
                severity: r.1,
                title: r.2,
                detail: r.3,
                last_notified_at: r.4,
                is_active: r.5,
            })
            .collect(),
        restore_checks: checks_raw
            .into_iter()
            .map(|r| BackupRestoreRow {
                backup_ref: r.0,
                status: r.1,
                duration_ms: r.2,
                tables_verified: r.3,
                rows_sample: r.4,
                error_detail: r.5,
                checked_at: r.6,
            })
            .collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

pub async fn admin_ops_stream(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    let Some(permit) = state.chat_hub.acquire_slot() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let rx = state.chat_hub.subscribe_ops_admin();
    let events = futures_util::stream::unfold(
        (rx, permit, false),
        |(mut rx, permit, hello)| async move {
            if !hello {
                let ev = Ok::<Event, Infallible>(
                    Event::default().event("connected").data(r#"{"ok":true}"#),
                );
                return Some((ev, (rx, permit, true)));
            }
            let data = match rx.recv().await {
                Ok(evt) => serde_json::to_string(&evt)
                    .unwrap_or_else(|_| r#"{"type":"updated"}"#.to_owned()),
                Err(RecvError::Lagged(_)) => r#"{"type":"sync"}"#.to_owned(),
                Err(RecvError::Closed) => return None,
            };
            let ev = Ok::<Event, Infallible>(Event::default().event("ops").data(data));
            Some((ev, (rx, permit, true)))
        },
    );
    let mut res = Sse::new(events).keep_alive(KeepAlive::default()).into_response();
    res.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    res.headers_mut().insert(
        "cache-control",
        HeaderValue::from_static("private, no-store, no-transform"),
    );
    Ok(res)
}

#[derive(Deserialize)]
pub struct MaintenanceToggleForm {
    enabled: String,
}

pub async fn admin_toggle_maintenance(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<MaintenanceToggleForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let enabled = f.enabled == "1" || f.enabled == "true";
    ops::set_read_only_mode(&state, admin.user_id, "admin", enabled).await?;
    Ok(Redirect::to("/admin/ops?flash=maintenance_updated").into_response())
}

pub async fn admin_b2b(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let search: String = q.q.trim().chars().take(80).collect();
    let pattern = format!("%{search}%");
    let rows = sqlx::query_as::<_, (Uuid, String, String, String, String, i64, String, String, String, String, String, String, String, String)>(
        "SELECT id, invoice_number, company_name, inn, kpp, amount_kopecks, vat_mode,
                status, upd_status, payment_purpose, bank_source,
                to_char(due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                coalesce(to_char(paid_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'), '—'),
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM b2b_invoices
         WHERE ($1 = '' OR (invoice_number || ' ' || company_name || ' ' || inn) ILIKE $2)
         ORDER BY (status = 'issued') DESC, created_at DESC
         LIMIT 120",
    )
    .bind(&search)
    .bind(&pattern)
    .fetch_all(&state.db)
    .await?;

    Ok(visitor::no_store(HtmlTemplate(AdminB2bTemplate {
        lang,
        query: search,
        invoices: rows
            .into_iter()
            .map(|r| B2bInvoiceRow {
                id: r.0.to_string(),
                invoice_number: r.1,
                company_name: r.2,
                inn: r.3,
                kpp: r.4,
                amount_rub: fmt_rub(r.5),
                vat_label: if r.6 == "no_vat" { "Без НДС".into() } else { r.6 },
                status_label: invoice_status_label(&r.7).into(),
                status: r.7,
                upd_label: upd_label(&r.8).into(),
                upd_status: r.8,
                payment_purpose: r.9,
                bank_source: r.10,
                due_at: r.11,
                paid_at: r.12,
                created_at: r.13,
            })
            .collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct AdminMatchBankForm {
    inn: String,
    amount_rub: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    bank_source: String,
    #[serde(default)]
    bank_reference: String,
}

pub async fn admin_b2b_match(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<AdminMatchBankForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let clean = f.amount_rub.trim().replace(' ', "").replace(',', ".");
    let kopecks = crate::services::payouts::nonnegative_rubles(&clean)
        .filter(|v| (1..=1_000_000_000).contains(v))
        .ok_or_else(|| AppError::BadRequest("Некорректная сумма платежа.".into()))?;
    let matched = commerce_plus::auto_match_bank_payment(
        &state.db,
        &f.inn,
        kopecks,
        &f.purpose,
        &f.bank_source,
        &f.bank_reference,
    )
    .await?;
    if let Some(inv_id) = matched {
        state.cache.invalidate_ops();
        ops::record_audit(
            &state.db,
            Some(admin.user_id),
            "admin",
            "b2b_invoices",
            "bank_auto_match",
            "b2b_invoice",
            &inv_id.to_string(),
            &format!("Платёж {} сопоставлен со счётом", fmt_rub(kopecks)),
            json!({ "inn": f.inn.trim(), "bank_source": f.bank_source }),
        )
        .await;
        return Ok(Redirect::to("/admin/b2b?flash=matched").into_response());
    }
    Ok(Redirect::to("/admin/b2b?flash=not_found").into_response())
}

pub async fn admin_b2b_mark_paid(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let mut tx = state.db.begin().await?;
    let order_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE b2b_invoices
         SET status = 'paid', bank_source = 'manual_admin', upd_status = 'pending',
             paid_at = coalesce(paid_at, now()), updated_at = now()
         WHERE id = $1 AND status = 'issued'
         RETURNING order_id",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?.ok_or_else(|| AppError::BadRequest("Счёт уже обработан или недоступен.".into()))?;
    if let Some(oid) = order_id {
        let paid_row: Option<(Uuid, i64)> = sqlx::query_as(
            "UPDATE orders SET status = 'paid', paid_at = coalesce(paid_at, now()) WHERE id = $1 AND status = 'pending' AND EXISTS (SELECT FROM b2b_invoices b WHERE b.id=$2 AND b.order_id=orders.id AND b.buyer_id=orders.buyer_id AND b.amount_kopecks=orders.total_kopecks) RETURNING buyer_id, total_kopecks",
        )
        .bind(oid).bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((buyer_id, total)) = paid_row {
            commerce_plus::accrue_partner_reward_tx(&mut tx, oid, total, buyer_id).await?;
        } else {
            return Err(AppError::BadRequest("Проверьте сумму и статус заказа.".into()));
        }
    }
    tx.commit().await?;
    state.cache.invalidate_ops();
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "b2b_invoices",
        "mark_paid",
        "b2b_invoice",
        &id.to_string(),
        "Счёт ООО/ИП отмечен оплаченным вручную",
        json!({}),
    )
    .await;
    Ok(Redirect::to("/admin/b2b?flash=paid").into_response())
}

pub async fn admin_promos(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let promos_fut = async {
        sqlx::query_as::<_, (Uuid, String, String, i16, i32, Option<i32>, String, bool, String)>(
            "SELECT id, code, scope_kind, discount_percent, used_count, max_uses,
                    coalesce(to_char(expires_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'), 'Бессрочно'),
                    enabled, note
             FROM platform_promo_codes
             ORDER BY created_at DESC
             LIMIT 100",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let bundles_fut = load_bundles_view_cached(&state);
    let cats_fut = async {
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name_ru FROM categories ORDER BY name_ru ASC LIMIT 100")
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
    };
    let mods_fut = async {
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, title FROM modules WHERE status = 'published' ORDER BY title ASC LIMIT 120")
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)
    };
    let (promos_raw, bundles, cats, mods) = tokio::try_join!(promos_fut, bundles_fut, cats_fut, mods_fut)?;

    Ok(visitor::no_store(HtmlTemplate(AdminPromosTemplate {
        lang,
        promos: promos_raw
            .into_iter()
            .map(|r| PromoCodeRow {
                id: r.0.to_string(),
                code: r.1,
                scope_label: r.2,
                discount_percent: r.3,
                used_count: r.4,
                max_uses_label: r.5.map_or_else(|| "∞".into(), |m| m.to_string()),
                expires_at: r.6,
                enabled: r.7,
                note: r.8,
            })
            .collect(),
        bundles,
        categories: cats.into_iter().map(|(id, label)| SimpleOption { id: id.to_string(), label }).collect(),
        modules: mods.into_iter().map(|(id, label)| SimpleOption { id: id.to_string(), label }).collect(),
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct AdminCreatePromoForm {
    code: String,
    #[serde(default)]
    scope_kind: String,
    #[serde(default)]
    category_id: String,
    #[serde(default)]
    module_id: String,
    discount_percent: i16,
    #[serde(default)]
    max_uses: Option<i32>,
    #[serde(default)]
    days_valid: Option<i32>,
    #[serde(default)]
    note: String,
}

pub async fn admin_create_promo(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<AdminCreatePromoForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let Some(code) = commerce_plus::normalize_promo_code(&f.code) else {
        return Err(AppError::BadRequest("Некорректный промокод (3–32 символа A-Z/0-9/_/-).".into()));
    };
    let (scope, cat_id, mod_id) = match f.scope_kind.as_str() {
        "category" => (
            "category",
            Uuid::parse_str(f.category_id.trim()).ok(),
            None,
        ),
        "module" => (
            "module",
            None,
            Uuid::parse_str(f.module_id.trim()).ok(),
        ),
        _ => ("all", None, None),
    };
    if scope == "category" && cat_id.is_none() || scope == "module" && mod_id.is_none() {
        return Err(AppError::BadRequest("Выберите категорию или модуль для промокода.".into()));
    }
    let disc = f.discount_percent.clamp(1, 70);
    let max_uses = f.max_uses.filter(|v| *v > 0);
    let days = f.days_valid.unwrap_or(60).clamp(1, 730);
    let note: String = f.note.trim().chars().take(200).collect();

    sqlx::query(
        "INSERT INTO platform_promo_codes
            (code, scope_kind, category_id, module_id, discount_percent, max_uses, expires_at, note)
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(days => $7), $8)",
    )
    .bind(&code)
    .bind(scope)
    .bind(cat_id)
    .bind(mod_id)
    .bind(disc)
    .bind(max_uses)
    .bind(days)
    .bind(&note)
    .execute(&state.db)
    .await?;

    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "promos",
        "create_platform_promo",
        "platform_promo_code",
        &code,
        &format!("Создан промокод {code} (−{disc}%)"),
        json!({ "scope": scope, "max_uses": max_uses }),
    )
    .await;
    Ok(Redirect::to("/admin/promos?flash=promo_created").into_response())
}

#[derive(Deserialize)]
pub struct AdminCreateBundleForm {
    slug: String,
    title: String,
    #[serde(default)]
    summary: String,
    discount_percent: i16,
}

pub async fn admin_create_bundle(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<AdminCreateBundleForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let slug = f.slug.trim().to_ascii_lowercase();
    if slug.len() < 3 || !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(AppError::BadRequest("Slug комплекта: строчная латиница, цифры и дефис.".into()));
    }
    let title: String = f.title.trim().chars().take(120).collect();
    let summary: String = f.summary.trim().chars().take(400).collect();
    let disc = f.discount_percent.clamp(5, 50);

    sqlx::query(
        "INSERT INTO module_bundles (slug, title, summary, discount_percent, is_featured, enabled, created_by)
         VALUES ($1, $2, $3, $4, true, true, $5)",
    )
    .bind(&slug)
    .bind(&title)
    .bind(&summary)
    .bind(disc)
    .bind(admin.user_id)
    .execute(&state.db)
    .await?;

    state.cache.bump_catalog();
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "bundles",
        "create_bundle",
        "module_bundle",
        &slug,
        &format!("Создан комплект «{title}» (−{disc}%)"),
        json!({}),
    )
    .await;
    Ok(Redirect::to("/admin/promos?flash=bundle_created").into_response())
}

pub async fn admin_tickets(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let search: String = q.q.trim().chars().take(80).collect();
    let pattern = format!("%{search}%");
    let rows = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, String, String, bool, String)>(
        "SELECT t.id, t.ticket_number, t.subject, t.category, t.status, t.priority,
                coalesce(m.title, 'Общий вопрос'), t.cms_context,
                to_char(t.sla_due_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                (t.status IN ('open','waiting_author') AND t.sla_due_at < now()),
                to_char(t.last_message_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI')
         FROM order_support_tickets t
         LEFT JOIN modules m ON m.id = t.module_id
         WHERE ($1 = '' OR (t.ticket_number || ' ' || t.subject) ILIKE $2)
         ORDER BY (t.status = 'escalated') DESC, (t.sla_due_at < now()) DESC, t.last_message_at DESC
         LIMIT 100",
    )
    .bind(&search)
    .bind(&pattern)
    .fetch_all(&state.db)
    .await?;
    let overdue_count = rows.iter().filter(|r| r.9).count() as i64;
    Ok(visitor::no_store(HtmlTemplate(AdminTicketsTemplate {
        lang,
        tickets: rows.into_iter().map(map_ticket_row).collect(),
        overdue_count,
        query: search,
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

pub async fn admin_ticket_detail(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, AppError> {
    let (ticket, messages) = load_ticket_thread(&state, id, true).await?;
    Ok(visitor::no_store(HtmlTemplate(TicketThreadTemplate {
        lang,
        viewer_role: "staff".into(),
        back_url: "/admin/tickets".into(),
        reply_url: format!("/admin/tickets/{id}/reply"),
        ticket,
        messages,
        flash: q.flash.unwrap_or_default(),
    }))
    .into_response())
}

pub async fn admin_ticket_reply(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(f): Form<TicketReplyForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let body: String = f.body.trim().chars().take(8000).collect();
    if body.is_empty() {
        return Err(AppError::BadRequest("Введите текст ответа.".into()));
    }
    let internal = f.is_internal.is_some();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO order_support_messages (ticket_id, author_id, author_role, body, is_internal)
         VALUES ($1, $2, 'staff', $3, $4)",
    )
    .bind(id)
    .bind(admin.user_id)
    .bind(&body)
    .bind(internal)
    .execute(&mut *tx)
    .await?;
    let next_status = if f.resolve.is_some() {
        "resolved"
    } else if internal {
        "escalated"
    } else {
        "waiting_customer"
    };
    sqlx::query(
        "UPDATE order_support_tickets
         SET status = $2,
             resolved_at = CASE WHEN $2 = 'resolved' THEN now() ELSE resolved_at END,
             last_message_at = now(),
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next_status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "tickets",
        if internal { "internal_note" } else { "staff_reply" },
        "order_support_ticket",
        &id.to_string(),
        &format!("Ответ поддержки по тикету (статус: {next_status})"),
        json!({ "internal": internal }),
    )
    .await;
    if !internal {
        notify_ticket_counterparty(&state, id, "buyer").await;
    }
    Ok(Redirect::to(&format!("/admin/tickets/{id}?flash=replied")).into_response())
}

#[derive(Deserialize)]
pub struct AuditFilterQuery {
    #[serde(default)]
    area: String,
}

pub async fn admin_audit(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<AuditFilterQuery>,
) -> Result<Response, AppError> {
    let area = q.area.trim().to_owned();
    let rows = sqlx::query_as::<_, (Uuid, String, String, String, String, String, String, String)>(
        "SELECT id, actor_label, area, action, target_type, target_id, summary,
                to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI:SS')
         FROM staff_audit_events
         WHERE ($1 = '' OR area = $1)
         ORDER BY created_at DESC
         LIMIT 200",
    )
    .bind(&area)
    .fetch_all(&state.db)
    .await?;

    Ok(visitor::no_store(HtmlTemplate(AdminAuditTemplate {
        lang,
        area_filter: area,
        events: rows
            .into_iter()
            .map(|r| AuditEventRow {
                id: r.0.to_string(),
                actor_label: r.1,
                area: r.2,
                action: r.3,
                target_type: r.4,
                target_id: r.5,
                summary: r.6,
                created_at: r.7,
            })
            .collect(),
    }))
    .into_response())
}

pub async fn admin_audit_csv(
    State(state): State<AppState>,
    Extension(_admin): Extension<AdminSession>,
    Query(q): Query<AuditFilterQuery>,
) -> Result<Response, AppError> {
    let area = q.area.trim();
    let rows = sqlx::query_as::<_, (String, String, String, String, String, String, String)>(
        "SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow', 'YYYY-MM-DD HH24:MI:SS'),
                actor_label, area, action, target_type, target_id, summary
         FROM staff_audit_events
         WHERE ($1 = '' OR area = $1)
         ORDER BY created_at DESC
         LIMIT 2000",
    )
    .bind(area)
    .fetch_all(&state.db)
    .await?;

    let mut csv = String::with_capacity(rows.len() * 140 + 80);
    csv.push_str("\u{FEFF}timestamp_msk;actor;area;action;target_type;target_id;summary\n");
    for r in rows {
        let line = [
            ops::csv_safe(&r.0),
            ops::csv_safe(&r.1),
            ops::csv_safe(&r.2),
            ops::csv_safe(&r.3),
            ops::csv_safe(&r.4),
            ops::csv_safe(&r.5),
            ops::csv_safe(&r.6),
        ]
        .join(";");
        csv.push_str(&line);
        csv.push('\n');
    }
    let mut res = Response::new(axum::body::Body::from(csv));
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    res.headers_mut().insert(
        "content-disposition",
        HeaderValue::from_static("attachment; filename=\"staff-audit-log.csv\""),
    );
    res.headers_mut().insert(
        "cache-control",
        HeaderValue::from_static("private, no-store"),
    );
    Ok(res)
}

// ============================================================================
// 6. Patch v41 Closure Handlers: DaData INN, Internal Sber Match, УПД, Bundle Items
// ============================================================================

#[derive(Deserialize)]
pub struct InnLookupQuery {
    inn: String,
}

pub async fn b2b_inn_lookup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<InnLookupQuery>,
) -> Result<Response, AppError> {
    let _user = require_customer(&state, &headers).await?;
    let Some(inn) = commerce_plus::validate_inn(&q.inn) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "found": false, "message": "Некорректный ИНН (10 или 12 цифр)." })),
        )
            .into_response());
    };
    let result = commerce_plus::lookup_inn_dadata(&inn).await;
    Ok(visitor::no_store(Json(result)).into_response())
}

#[derive(Deserialize)]
pub struct InternalB2bMatchPayload {
    inn: String,
    amount_kopecks: i64,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    bank_source: String,
    #[serde(default)]
    bank_reference: String,
}

/// Server-to-server endpoint for `scripts/sber_statements.py` protected by `B2B_STATEMENT_TOKEN`.
pub async fn internal_b2b_statement_match(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(p): Json<InternalB2bMatchPayload>,
) -> Result<Response, AppError> {
    let expected = std::env::var("B2B_STATEMENT_TOKEN").unwrap_or_default();
    let expected_b = expected.trim().as_bytes();
    if expected_b.len() < 16 {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    let got = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim()
        .as_bytes();
    let got_digest = Sha256::digest(got);
    let expected_digest = Sha256::digest(expected_b);
    if !bool::from(got_digest.ct_eq(&expected_digest)) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    if p.amount_kopecks <= 0 {
        return Ok(Json(json!({ "matched": false })).into_response());
    }
    let matched = commerce_plus::auto_match_bank_payment(
        &state.db,
        &p.inn,
        p.amount_kopecks,
        &p.purpose,
        &p.bank_source,
        &p.bank_reference,
    )
    .await?;
    if matched.is_some() {
        state.cache.invalidate_ops();
    }
    Ok(Json(json!({
        "matched": matched.is_some(),
        "invoice_id": matched.map(|id| id.to_string()),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct AdminUpdForm {
    upd_status: String,
    #[serde(default)]
    diadoc_doc_id: String,
}

pub async fn admin_b2b_update_upd(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(f): Form<AdminUpdForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let next = match f.upd_status.as_str() {
        "pending" => "pending",
        "sent_diadoc" => "sent_diadoc",
        "signed" => "signed",
        "not_needed" => "not_needed",
        _ => return Err(AppError::BadRequest("Недопустимый статус УПД.".into())),
    };
    let doc_id: String = f.diadoc_doc_id.trim().chars().take(120).collect();
    sqlx::query(
        "UPDATE b2b_invoices
         SET upd_status = $2,
             diadoc_doc_id = CASE WHEN $3 <> '' THEN $3 ELSE diadoc_doc_id END,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next)
    .bind(&doc_id)
    .execute(&state.db)
    .await?;
    state.cache.invalidate_ops();
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "b2b_invoices",
        "upd_status",
        "b2b_invoice",
        &id.to_string(),
        &format!("Статус УПД обновлён: {next}"),
        json!({ "diadoc_doc_id": doc_id }),
    )
    .await;
    Ok(Redirect::to("/admin/b2b?flash=upd_updated").into_response())
}

#[derive(Deserialize)]
pub struct AdminBundleItemForm {
    module_id: Uuid,
}

pub async fn admin_bundle_add_item(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path(bundle_id): Path<Uuid>,
    Form(f): Form<AdminBundleItemForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    sqlx::query(
        "INSERT INTO module_bundle_items (bundle_id, module_id)
         VALUES ($1, $2)
         ON CONFLICT (bundle_id, module_id) DO NOTHING",
    )
    .bind(bundle_id)
    .bind(f.module_id)
    .execute(&state.db)
    .await?;
    state.cache.bump_catalog();
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "bundles",
        "add_bundle_item",
        "module_bundle",
        &bundle_id.to_string(),
        "Модуль добавлен в комплект",
        json!({ "module_id": f.module_id }),
    )
    .await;
    Ok(Redirect::to("/admin/promos?flash=item_added").into_response())
}

pub async fn admin_bundle_remove_item(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Path((bundle_id, module_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    sqlx::query(
        "DELETE FROM module_bundle_items WHERE bundle_id = $1 AND module_id = $2",
    )
    .bind(bundle_id)
    .bind(module_id)
    .execute(&state.db)
    .await?;
    state.cache.bump_catalog();
    ops::record_audit(
        &state.db,
        Some(admin.user_id),
        "admin",
        "bundles",
        "remove_bundle_item",
        "module_bundle",
        &bundle_id.to_string(),
        "Модуль удалён из комплекта",
        json!({ "module_id": module_id }),
    )
    .await;
    Ok(Redirect::to("/admin/promos?flash=item_removed").into_response())
}

/// Sends a best-effort email notification to the ticket counterparty (never called for internal notes).
async fn notify_ticket_counterparty(
    state: &AppState,
    ticket_id: Uuid,
    recipient_kind: &str, // "buyer" | "seller"
) {
    let row: Option<(String, Option<String>)> = match recipient_kind {
        "buyer" => sqlx::query_as(
            "SELECT t.ticket_number, u.email FROM order_support_tickets t JOIN users u ON u.id = t.buyer_id WHERE t.id = $1 AND NOT u.is_anonymized",
        )
        .bind(ticket_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten(),
        _ => sqlx::query_as(
            "SELECT t.ticket_number, u.email FROM order_support_tickets t JOIN users u ON u.id = t.seller_id WHERE t.id = $1 AND t.seller_id IS NOT NULL AND NOT u.is_anonymized",
        )
        .bind(ticket_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten(),
    };
    let Some((tnum, Some(email))) = row else { return };
    if let Some(clean) = mail::email_address(&email) {
        let path = if recipient_kind == "buyer" {
            format!("/account/tickets/{ticket_id}")
        } else {
            format!("/seller/tickets/{ticket_id}")
        };
        let _ = mail::send_plain_notice(
            &state.config.primary_origin,
            &clean,
            &format!("Новый ответ по тикету {tnum}"),
            &format!("По вашему обращению {tnum} появился новый ответ."),
            &path,
        )
        .await;
    }
}
