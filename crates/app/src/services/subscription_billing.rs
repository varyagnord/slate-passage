//! Production acquiring & 54-FZ fiscalization helpers for module subscriptions.
//! Integrates with CloudPayments (hosted checkout + token recurring charges) and
//! CloudKassir / Cloud-Cheки / MSPOS-K (FFD 1.2 income + monthly support offset receipts).
//!
//! Safety invariants:
//! - No live secrets hardcoded; all credentials come strictly from server env / AppState.
//! - Unknown HTTP outcomes transition dispatch/fiscal rows to 'reconcile' and NEVER auto-retry.
//! - Auto-renewal charges stay strictly gated behind SUBSCRIPTION_AUTOPAY_ENABLED=1 and AUTH_SETTINGS_KEY.

use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    services::{elba, oauth_secret, subscriptions},
    state::AppState,
};

pub fn secret_ready(secret: &str) -> bool {
    !secret.trim().is_empty() && !secret.contains("replace_me")
}

pub fn acquiring_ready(state: &AppState) -> bool {
    matches!(state.config.cloudpayments_mode.as_str(), "test" | "live")
        && secret_ready(&state.config.cloudpayments_public_id)
        && secret_ready(&state.config.cloudpayments_api_secret)
        && (state.config.cloudpayments_mode == "test"
            || state.config.primary_origin.scheme() == "https")
}

pub fn kassir_ready(state: &AppState) -> bool {
    secret_ready(&state.config.cloudpayments_public_id)
        && secret_ready(&state.config.cloudkassir_api_secret)
}

pub fn autopay_enabled() -> bool {
    std::env::var("SUBSCRIPTION_AUTOPAY_ENABLED").as_deref() == Ok("1") && oauth_secret::configured()
}

pub fn kopecks_decimal(amount: i64) -> serde_json::Number {
    let text = format!("{}.{:02}", amount / 100, (amount % 100).abs());
    text.parse().unwrap_or_else(|_| serde_json::Number::from(0))
}

pub fn valid_payment_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("orders.cloudpayments.ru")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
    })
}

pub fn valid_receipt_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

pub fn numeric_tx_id(input: &str) -> bool {
    !input.is_empty() && input.len() <= 20 && input.bytes().all(|b| b.is_ascii_digit())
}

pub fn interval_months(unit: &str) -> i32 {
    match unit {
        "monthly" => 1,
        "quarterly" => 3,
        "yearly" => 12,
        other => other
            .strip_prefix('m')
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|n| (2..=11).contains(n))
            .unwrap_or(1),
    }
}

pub fn interval_label_ru(unit: &str) -> String {
    match unit {
        "monthly" => "1 месяц".to_owned(),
        "quarterly" => "3 месяца".to_owned(),
        "yearly" => "1 год".to_owned(),
        other => format!("{} мес.", interval_months(other)),
    }
}

pub fn interval_short_ru(unit: &str) -> String {
    match unit {
        "monthly" => "мес".to_owned(),
        "quarterly" => "квартал".to_owned(),
        "yearly" => "год".to_owned(),
        other => format!("{} мес", interval_months(other)),
    }
}

pub fn model_label_ru(model: &str) -> &'static str {
    match model {
        "active_license" => "Срочная лицензия на модуль",
        "updates_support" => "Обновления и поддержка",
        "support" => "Поддержка модуля (услуга)",
        _ => "Подписка",
    }
}

pub fn status_label_ru(status: &str) -> &'static str {
    match status {
        "pending_payment" => "Ожидает оплаты",
        "trialing" => "Пробный период",
        "active" => "Активна",
        "past_due" => "Нужна оплата (льготный период)",
        "paused" => "На паузе",
        "canceled" => "Отменена",
        "expired" => "Завершена",
        _ => "Неизвестно",
    }
}

pub fn fiscal_status_label_ru(status: &str) -> &'static str {
    match status {
        "pending" => "В очереди в кассу",
        "awaiting_service" => "Ждёт оказания этапа",
        "submitted" => "Отправлен в кассу",
        "issued" => "Чек выдан",
        "reconcile" => "Требует сверки",
        "failed" => "Ошибка выдачи",
        "voided" => "Аннулирован",
        "not_required" => "Не требуется",
        _ => "В обработке",
    }
}

/// Token AAD binds ciphertext strictly to a single subscription UUID.
pub fn token_aad(subscription_id: Uuid) -> String {
    format!("subscription-token:{subscription_id}")
}

/// Build an FFD 1.2 compliant CloudPayments / CloudKassir `customerReceipt` payload
/// from integer-kopeck SQL `subscription_lines(...)`.
pub async fn build_customer_receipt(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    seller_id: Uuid,
    module_title: &str,
    billing_model: &str,
    total_kopecks: i64,
    support_kopecks: i64,
    email: &str,
    receipt_lines: &Value,
    fiscal_source: &str,
    is_test: bool,
) -> Result<Value> {
    let fiscal_cfg = elba::load_fiscal_config(&mut **tx).await?;
    let lines = receipt_lines
        .as_array()
        .context("receipt_lines must be a JSON array")?;
    ensure!(!lines.is_empty(), "receipt_lines must not be empty");

    // Check whether seller operates under agency scheme with verified purveyor tags.
    let agent_row: Option<(bool, Option<i32>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT coalesce(f.is_agent_sale, false), f.vat_code,
                    coalesce(sp.legal_name, u.seller_legal_name),
                    coalesce(sp.inn, u.seller_inn),
                    u.seller_phone
             FROM users u
             LEFT JOIN seller_profiles sp ON sp.user_id = u.id
             LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = u.id
             WHERE u.id = $1",
        )
        .bind(seller_id)
        .fetch_optional(&mut **tx)
        .await?;

    let (is_agent, seller_vat, _,seller_inn,_) = agent_row.context("Не найден продавец")?;
    let vat_code=if is_agent {seller_vat} else {fiscal_cfg.direct_vat_code};
    ensure!(is_agent || seller_inn.as_deref()==Some(fiscal_cfg.issuer_inn.as_str()),"Не подтверждена прямая продажа");
    let supplier=if is_agent {
        ensure!(fiscal_source!="cloud_checks","Провайдер не поддерживает агентский чек");
        Some(crate::routes::cloud_checkout::local_supplier(&mut **tx,seller_id).await?.context("Нет проверенных данных принципала")?)
    } else {None};
    if fiscal_source=="mspos" {
        ensure!(!is_test && fiscal_cfg.kkt_taxation_system==1 && vat_code.is_none() && email.len()<=64 && total_kopecks<=100000000,"Недопустимый режим кассы");
        ensure!(sqlx::query_scalar::<_,bool>("SELECT subscription_sdk AND (NOT $1 OR agent_sdk) FROM mspos_control").bind(is_agent).fetch_one(&mut **tx).await?, "Требуется обновление приложения кассы");
    }
    let _=(module_title,billing_model,support_kopecks);
    let mut sum_check: i64 = 0;
    let mut items = Vec::with_capacity(lines.len());
    for line in lines {
        let label = line
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("Подписка Мир OpenCart")
            .chars()
            .take(128)
            .collect::<String>();
        let object = line.get("object").and_then(Value::as_i64).unwrap_or(9);
        let method = line.get("method").and_then(Value::as_i64).unwrap_or(4);
        let amount_k = line
            .get("amount_kopecks")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        ensure!(amount_k > 0, "Invalid receipt line amount");
        sum_check += amount_k;

        let mut item = json!({
            "label": label,
            "price": kopecks_decimal(amount_k),
            "quantity": 1,
            "amount": kopecks_decimal(amount_k),
            "vat": vat_code,
            "method": method,
            "object": object,
            "measurementUnit": if object == 4 { "усл" } else { "шт" }
        });

        if let Some((name,inn,phone))=&supplier {
            item["AgentSign"]=json!(if fiscal_source=="mspos"{64}else{6});
            item["PurveyorData"]=json!({"Name":name,"Inn":inn,"Phone":phone});
        }
        items.push(item);
    }
    ensure!(sum_check == total_kopecks, "Receipt lines sum mismatch");

    Ok(json!({
        "cloudpayments": {
            "customerReceipt": {
                "Items": items,
                "calculationPlace":"miropencart.ru", "russiaTimeZone":2, "isInternetPayment":true,
                "taxationSystem": fiscal_cfg.kkt_taxation_system,
                "email": email,
                "isBso": false,
                "amounts": {
                    "electronic": kopecks_decimal(total_kopecks),
                    "advancePayment": 0,
                    "credit": 0,
                    "provision": 0
                }
            }
        }
    }))
}

/// Build an FFD 1.2 offset receipt payload (`зачёт аванса`, `method=4`, `electronic=0`).
pub fn build_offset_receipt_payload(
    fiscal_cfg: &elba::PlatformFiscalConfig,
    email: &str,
    lines: &Value,
    offset_kopecks: i64,
    invoice_id: Uuid,
    installment: i32,
) -> Result<Value> {
    let arr = lines.as_array().context("offset lines must be JSON array")?;
    ensure!(!arr.is_empty() && offset_kopecks > 0, "Invalid offset receipt");
    let mut items = Vec::with_capacity(arr.len());
    let mut sum: i64 = 0;
    for l in arr {
        let amt = l.get("amount_kopecks").and_then(Value::as_i64).unwrap_or(0);
        ensure!(amt > 0, "Invalid offset line amount");
        sum += amt;
        items.push(json!({
            "label": l.get("label").and_then(Value::as_str).unwrap_or("Техническая поддержка").chars().take(128).collect::<String>(),
            "price": kopecks_decimal(amt),
            "quantity": 1,
            "amount": kopecks_decimal(amt),
            "vat": fiscal_cfg.direct_vat_code,
            "method": 4,
            "object": 4,
            "measurementUnit": "усл"
        }));
    }
    ensure!(sum == offset_kopecks, "Offset receipt sum mismatch");

    Ok(json!({
        "Inn": fiscal_cfg.issuer_inn,
        "Type": "Income",
        "InvoiceId": format!("{invoice_id}-s{installment}"),
        "CustomerReceipt": {
            "Items": items,
            "taxationSystem": fiscal_cfg.kkt_taxation_system,
            "email": email,
            "isBso": false,
            "amounts": {
                "electronic": 0,
                "advancePayment": kopecks_decimal(offset_kopecks),
                "credit": 0,
                "provision": 0
            }
        }
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CloudOrderModel {
    id: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CloudOrderResp {
    success: bool,
    model: Option<CloudOrderModel>,
}

/// Create a CloudPayments hosted payment URL for an initial or manual renewal invoice.
pub async fn create_payment_url(
    state: &AppState,
    invoice_id: Uuid,
    buyer_id: Uuid,
    email: &str,
    title: &str,
    amount_kopecks: i64,
    receipt_payload: &Value,
    fiscal_source: &str,
) -> Result<(String, String)> {
    ensure!(acquiring_ready(state), "Эквайринг не настроен");
    let base = state.config.primary_origin.as_str().trim_end_matches('/');
    let return_path = format!("/subscriptions/invoices/{invoice_id}");
    let mut payload = json!({
        "Amount": kopecks_decimal(amount_kopecks),
        "Currency": "RUB",
        "Description": title.chars().take(200).collect::<String>(),
        "RequireConfirmation": false,
        "SendEmail": false,
        "InvoiceId": invoice_id,
        "AccountId": buyer_id,
        "OfferUri": format!("{base}/legal/offer"),
        "SuccessRedirectUrl": format!("{base}{return_path}?payment=success"),
        "FailRedirectUrl": format!("{base}{return_path}?payment=fail"),
    });
    if fiscal_source == "cloud_checks" {
        payload["Email"] = json!(email);
        payload["JsonData"] = receipt_payload.clone();
    }

    let resp: CloudOrderResp = state
        .http
        .post("https://api.cloudpayments.ru/orders/create")
        .basic_auth(
            &state.config.cloudpayments_public_id,
            Some(&state.config.cloudpayments_api_secret),
        )
        .header("X-Request-ID", invoice_id.to_string())
        .json(&payload)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let model = resp
        .model
        .filter(|_| resp.success)
        .filter(|m| valid_payment_url(&m.url))
        .context("CloudPayments returned no valid payment URL")?;
    Ok((model.id, model.url))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct KassirResp {
    success: bool,
    message: Option<String>,
    model: Option<KassirModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct KassirModel {
    id: Option<String>,
}

/// Dispatch pending 54-FZ fiscal jobs (`income` and attested `support_offset`) to CloudKassir.
/// Marks each job 'submitted' BEFORE making the HTTP call so a timeout moves to 'reconcile'
/// and NEVER double-issues a fiscal document.
pub async fn dispatch_fiscal_jobs(state: &AppState) -> Result<()> {
    if !kassir_ready(state) {
        return Ok(());
    }
    let fiscal_cfg = elba::load_fiscal_config(&state.db).await?;
    if fiscal_cfg.issuer_inn.trim().is_empty() {
        return Ok(());
    }

    #[derive(sqlx::FromRow)]
    struct JobRow {
        invoice_id: Uuid,
        kind: String,
        installment: i32,
        request_id: Uuid,
        lines: Value,
        electronic_kopecks: i64,
        offset_kopecks: i64,
        buyer_email: String,
        receipt_payload: Option<Value>,
        fiscal_source: Option<String>,
    }

    let mut tx = state.db.begin().await?;
    let jobs: Vec<JobRow> = sqlx::query_as(
        "UPDATE subscription_receipt_jobs j
         SET state = 'submitted', submitted_at = now(), attempts = attempts + 1
         FROM (
           SELECT j2.invoice_id, j2.kind, j2.installment
           FROM subscription_receipt_jobs j2
           JOIN subscription_invoices i2 ON i2.id = j2.invoice_id
           JOIN module_subscriptions s2 ON s2.id = i2.subscription_id
           JOIN users bu2 ON bu2.id = s2.buyer_id
           WHERE j2.state = 'pending'
             AND j2.kind IN ('income', 'support_offset', 'refund')
             AND coalesce(i2.fiscal_source, 'cloud_kassir_own_kkt') = 'cloud_kassir_own_kkt'
             AND (j2.next_attempt_at IS NULL OR j2.next_attempt_at <= now())
             AND coalesce(nullif(i2.buyer_email, ''), bu2.email, '') <> ''
           ORDER BY j2.created_at
           LIMIT 8
           FOR UPDATE OF j2 SKIP LOCKED
         ) picked
         JOIN subscription_invoices i ON i.id = picked.invoice_id
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN users bu ON bu.id = s.buyer_id
         WHERE j.invoice_id = picked.invoice_id
           AND j.kind = picked.kind
           AND j.installment = picked.installment
         RETURNING j.invoice_id, j.kind, j.installment, j.request_id, j.lines,
                   j.electronic_kopecks, j.offset_kopecks,
                   coalesce(nullif(i.buyer_email, ''), bu.email, '') AS buyer_email,
                   i.receipt_payload, i.fiscal_source",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    for job in jobs {
        if job.fiscal_source.as_deref().unwrap_or("cloud_kassir_own_kkt") != "cloud_kassir_own_kkt" {
            continue;
        }
        let mut receipt=job.receipt_payload.as_ref().and_then(|v|v.pointer("/cloudpayments/customerReceipt")).cloned().unwrap_or(Value::Null);
        let mut items=Vec::new();
        let mut total=0;
        for line in job.lines.as_array().into_iter().flatten(){
            let Some(mut item)=receipt["Items"].as_array().and_then(|v|v.iter().find(|i|i["object"]==line["object"])).cloned() else {continue};
            let Some(k)=line["amount_kopecks"].as_i64().filter(|k|*k>0) else {continue};
            total+=k;
            item["price"]=json!(kopecks_decimal(k));
            item["amount"]=item["price"].clone();
            item["method"]=line["method"].clone();
            item["label"]=line["label"].clone();
            items.push(item);
        }
        if total!=job.electronic_kopecks+job.offset_kopecks || items.is_empty(){
            mark_job_reconcile(state,&job.invoice_id,&job.kind,job.installment,"Missing fiscal snapshot").await;
            continue;
        }
        receipt["Items"]=json!(items);
        receipt["amounts"]=json!({"electronic":kopecks_decimal(job.electronic_kopecks),"advancePayment":kopecks_decimal(job.offset_kopecks)});
        let body=json!({"Inn":fiscal_cfg.issuer_inn,"Type":if job.kind=="refund"{"IncomeReturn"}else{"Income"},
         "InvoiceId":format!("{}-{}-{}",job.invoice_id,job.kind,job.installment),"CustomerReceipt":receipt});

        let result = state
            .http
            .post("https://api.cloudkassir.ru/kkt/receipt")
            .basic_auth(
                &state.config.cloudpayments_public_id,
                Some(&state.config.cloudkassir_api_secret),
            )
            .header("X-Request-ID", job.request_id.to_string())
            .json(&body)
            .send()
            .await;

        match result {
            Ok(resp) if resp.status().is_success() => match resp.json::<KassirResp>().await {
                Ok(parsed) if parsed.success => {
                    let doc_id = parsed
                        .model
                        .and_then(|m| m.id)
                        .unwrap_or_else(|| job.request_id.to_string());
                    let _ = sqlx::query(
                        "UPDATE subscription_receipt_jobs
                         SET provider_document_id = coalesce(nullif(provider_document_id, ''), $4),
                             last_error = ''
                         WHERE invoice_id = $1 AND kind = $2 AND installment = $3",
                    )
                    .bind(job.invoice_id)
                    .bind(&job.kind)
                    .bind(job.installment)
                    .bind(&doc_id)
                    .execute(&state.db)
                    .await;
                    if job.kind == "income" {
                        let _ = sqlx::query(
                            "UPDATE subscription_invoices SET fiscal_receipt_status = 'submitted'
                             WHERE id = $1 AND fiscal_receipt_status = 'pending'",
                        )
                        .bind(job.invoice_id)
                        .execute(&state.db)
                        .await;
                    }
                }
                Ok(parsed) => {
                    let msg = parsed
                        .message
                        .unwrap_or_else(|| "Касса отклонила запрос".to_owned());
                    mark_job_reconcile(state, &job.invoice_id, &job.kind, job.installment, &msg).await;
                }
                Err(err) => {
                    mark_job_reconcile(state, &job.invoice_id, &job.kind, job.installment, &err.to_string()).await;
                }
            },
            Ok(resp) => {
                let msg = format!("HTTP {}", resp.status().as_u16());
                mark_job_reconcile(state, &job.invoice_id, &job.kind, job.installment, &msg).await;
            }
            Err(err) => {
                mark_job_reconcile(state, &job.invoice_id, &job.kind, job.installment, &err.to_string()).await;
            }
        }
    }
    Ok(())
}

async fn mark_job_reconcile(
    state: &AppState,
    invoice_id: &Uuid,
    kind: &str,
    installment: i32,
    err: &str,
) {
    let clean: String = err.chars().take(240).collect();
    let _ = sqlx::query(
        "UPDATE subscription_receipt_jobs
         SET state = 'reconcile', last_error = $4
         WHERE invoice_id = $1 AND kind = $2 AND installment = $3 AND state = 'submitted'",
    )
    .bind(invoice_id)
    .bind(kind)
    .bind(installment)
    .bind(&clean)
    .execute(&state.db)
    .await;
    if kind == "income" {
        let _ = sqlx::query(
            "UPDATE subscription_invoices
             SET fiscal_receipt_status = 'reconcile', last_error = $2
             WHERE id = $1 AND fiscal_receipt_status IN ('pending', 'submitted')",
        )
        .bind(invoice_id)
        .bind(&clean)
        .execute(&state.db)
        .await;
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChargeResp {
    success: bool,
    message: Option<String>,
    model: Option<ChargeModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChargeModel {
    transaction_id: Option<i64>,
    reason_code: Option<i64>,
    card_holder_message: Option<String>,
}

/// Charge reserved renewal invoices via CloudPayments token billing when explicitly enabled.
/// Uses SQL `claim_renewal(invoice_id)` so a timeout NEVER triggers a duplicate automatic charge.
pub async fn charge_claimed_renewals(state: &AppState) -> Result<()> {
    let policy = load_policy(&state.db).await;
    if !policy.autopay_allowed() || !acquiring_ready(state) {
        return Ok(());
    }

    let mut guard=state.db.begin().await?;
    let Ok(source)=crate::routes::mspos::mode(&mut guard,state).await else {return Ok(())};
    guard.commit().await?;
    let candidates: Vec<(Uuid, Uuid, Uuid, i64, String, Vec<u8>, Option<Value>)> = sqlx::query_as(
        "SELECT i.id, s.id, s.buyer_id, i.amount_kopecks, i.buyer_email, s.payment_token_cipher, i.receipt_payload
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         WHERE i.status = 'pending'
           AND i.kind = 'renewal' AND i.fiscal_source=$1 AND i.terminal_public_id=$2 AND i.receipt_payload IS NOT NULL AND i.is_test=$3
           AND i.voided_at IS NULL
           AND i.provider = 'cloudpayments'
           AND s.auto_renew = TRUE
           AND s.status IN ('active', 'trialing')
           AND s.payment_token_cipher IS NOT NULL
           AND s.payment_provider=i.provider AND s.mandate_amount=i.amount_kopecks
           AND i.period_start=s.current_period_end AND i.period_start<=now() AND i.period_end>now()
           AND i.receipt_lines IS NOT NULL AND commerce_allowed(s.seller_id,0)
           AND EXISTS (SELECT FROM module_subscription_plans p WHERE p.id=s.plan_id AND p.enabled
             AND p.seller_id=s.seller_id AND p.interval_unit=s.mandate_interval AND p.price_kopecks=i.amount_kopecks
             AND (p.support_kopecks=0 OR p.support_schedule IS NOT NULL))
           AND NOT EXISTS (SELECT 1 FROM renewal_dispatch d WHERE d.invoice_id = i.id)
         ORDER BY i.created_at,i.id
         LIMIT 8",
    ).bind(&source).bind(&state.config.cloudpayments_public_id).bind(state.config.cloudpayments_mode=="test")
    .fetch_all(&state.db)
    .await?;

    for (invoice_id, sub_id, buyer_id, amount_kopecks, email, token_cipher, receipt_payload) in candidates {
        let mut tx = state.db.begin().await?;
        if crate::routes::mspos::mode(&mut tx,state).await.ok().as_ref()!=Some(&source) {break}
        let req_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT claim_renewal($1) FROM subscription_policy
             WHERE id=1 AND mode='autopay' AND revision=$2 FOR SHARE",
        )
            .bind(invoice_id)
            .bind(policy.revision)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
        let Some(request_id) = req_id else {
            continue;
        };
        // claim_renewal holds the subscription lock. Roll back the reservation
        // if the mandate token changed since candidate selection.
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM module_subscriptions WHERE id=$1 AND payment_token_cipher=$2)",
        )
        .bind(sub_id)
        .bind(&token_cipher)
        .fetch_one(&mut *tx)
        .await? {
            continue;
        }
        tx.commit().await?;

        let token_bytes = match oauth_secret::open(&token_cipher, &token_aad(sub_id)) {
            Ok(b) => b,
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
                )
                .bind(invoice_id)
                .execute(&state.db)
                .await;
                tracing::warn!(%sub_id, error = %err, "Failed to decrypt subscription payment token");
                continue;
            }
        };
        let Ok(token) = String::from_utf8(token_bytes) else {
            let _ = sqlx::query(
                "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
            )
            .bind(invoice_id)
            .execute(&state.db)
            .await;
            continue;
        };

        let mut payload = json!({
            "Amount": kopecks_decimal(amount_kopecks),
            "Currency": "RUB",
            "AccountId": buyer_id,
            "InvoiceId": invoice_id,
            "Token": token,
            "Description": "Продление подписки Мир OpenCart",
            "TrInitiatorCode": 0,
        });
        if source=="cloud_checks" {
        if !email.is_empty() {
            payload["Email"] = json!(email);
        }
        if let Some(rp) = receipt_payload {
            payload["JsonData"] = rp;
        }
        }

        let resp = state
            .http
            .post("https://api.cloudpayments.ru/payments/tokens/charge")
            .basic_auth(
                &state.config.cloudpayments_public_id,
                Some(&state.config.cloudpayments_api_secret),
            )
            .header("X-Request-ID", request_id.to_string())
            .json(&payload)
            .send()
            .await;

        match resp {
            Ok(r) if r.status().is_success() => match r.json::<ChargeResp>().await {
                Ok(parsed) if parsed.success => {
                    if let Some(tx_id) = parsed.model.and_then(|m| m.transaction_id).map(|v| v.to_string()) {
                        let mut settle_tx = state.db.begin().await?;
                        match subscriptions::apply_verified_renewal(
                            &mut settle_tx,
                            invoice_id,
                            "cloudpayments",
                            &tx_id,
                            amount_kopecks,
                            "RUB",
                        )
                        .await
                        {
                            Ok(_) => {
                                let _ = sqlx::query(
                                    "UPDATE renewal_dispatch SET state = 'confirmed', bank_reference = $2
                                     WHERE invoice_id = $1 AND state = 'sending'",
                                )
                                .bind(invoice_id)
                                .bind(&tx_id)
                                .execute(&mut *settle_tx)
                                .await;
                                let _ = settle_tx.commit().await;
                                state.cache.bump_licensing();
                            }
                            Err(err) => {
                                let _ = settle_tx.rollback().await;
                                let _ = sqlx::query(
                                    "UPDATE renewal_dispatch SET state = 'reconcile'
                                     WHERE invoice_id = $1 AND state = 'sending'",
                                )
                                .bind(invoice_id)
                                .execute(&state.db)
                                .await;
                                tracing::warn!(%invoice_id, error = %err, "Failed to settle charged renewal");
                            }
                        }
                    } else {
                        let _ = sqlx::query(
                            "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
                        )
                        .bind(invoice_id)
                        .execute(&state.db)
                        .await;
                    }
                }
                Ok(parsed) => {
                    let reason = parsed
                        .model
                        .as_ref()
                        .and_then(|m| m.card_holder_message.clone())
                        .or(parsed.message)
                        .unwrap_or_else(|| "Платёж отклонён банком".to_owned());
                    let has_decline = parsed.model.and_then(|m| m.reason_code).unwrap_or(0) > 0;
                    if has_decline {
                        let _ = mark_renewal_declined(state, sub_id, invoice_id, &reason).await;
                    } else {
                        let _ = sqlx::query(
                            "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
                        )
                        .bind(invoice_id)
                        .execute(&state.db)
                        .await;
                    }
                }
                Err(_) => {
                    let _ = sqlx::query(
                        "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
                    )
                    .bind(invoice_id)
                    .execute(&state.db)
                    .await;
                }
            },
            _ => {
                // Timeout or 5xx — never auto-retry blindly.
                let _ = sqlx::query(
                    "UPDATE renewal_dispatch SET state = 'reconcile' WHERE invoice_id = $1 AND state = 'sending'",
                )
                .bind(invoice_id)
                .execute(&state.db)
                .await;
            }
        }
    }
    Ok(())
}

pub async fn mark_renewal_declined(
    state: &AppState,
    sub_id: Uuid,
    invoice_id: Uuid,
    reason: &str,
) -> Result<()> {
    let clean: String = reason.chars().take(240).collect();
    let mut tx = state.db.begin().await?;
    let changed=sqlx::query(
        "UPDATE subscription_invoices SET status = 'failed', last_error = $2
         WHERE id = $1 AND status = 'pending'",
    )
    .bind(invoice_id)
    .bind(&clean)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected()!=1 {return Ok(())}
    sqlx::query(
        "UPDATE renewal_dispatch SET state = 'declined' WHERE invoice_id = $1 AND state IN ('sending','reconcile')",
    )
    .bind(invoice_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE module_subscriptions s
         SET status = 'past_due',
             grace_until = coalesce(s.grace_until, s.current_period_end + make_interval(days => p.grace_days)),
             dunning_attempts = 0,
             next_dunning_at = now() + make_interval(days => (SELECT dunning_days[1]::int FROM subscription_policy WHERE id=1)),
             last_charge_error = $2,
             updated_at = now()
         FROM module_subscription_plans p
         WHERE s.id = $1 AND p.id = s.plan_id AND s.status IN ('active', 'trialing')",
    )
    .bind(sub_id)
    .bind(&clean)
    .execute(&mut *tx)
    .await?;
    subscriptions::enqueue_subscription_webhook(&mut tx, sub_id, "subscription.payment_failed", 0).await?;
    if let Ok(Some((buyer_id, email, m_title, amt_k))) = sqlx::query_as::<_, (Uuid, String, String, i64)>(
        "SELECT s.buyer_id, u.email, m.title, i.amount_kopecks
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         WHERE i.id = $1 AND EXISTS(SELECT FROM subscription_policy WHERE reminders IN ('all','failures'))",
    )
    .bind(invoice_id)
    .fetch_optional(&mut *tx)
    .await
    {
        let base = state.config.primary_origin.as_str().trim_end_matches('/');
        let rub = format!("{}.{:02}", amt_k / 100, (amt_k % 100).abs());
        let subject = format!("Оплата подписки «{m_title}» отклонена");
        let body = format!(
            "Здравствуйте!\n\nНе удалось списать {rub} ₽ за подписку «{m_title}» ({clean}).\nВы можете оплатить продление вручную: {base}/subscriptions/invoices/{invoice_id}\n\nМир OpenCart"
        );
        let key = format!("failed:{invoice_id}");
        let _ = enqueue_notice(&mut tx, sub_id, Some(invoice_id), "payment_failed", &email, &subject, &body, &key).await;
        let _ = crate::services::notifications_hub::enqueue_subscription_tx(
            &mut tx,
            buyer_id,
            "warning",
            &subject,
            &format!("Не удалось списать {rub} ₽. Оплатите счёт вручную, чтобы сохранить лицензию."),
            &format!("/subscriptions/invoices/{invoice_id}"),
            &key,
        )
        .await;
    }
    tx.commit().await?;
    crate::services::web_push::wake_worker();
    state.cache.bump_licensing();
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SubscriptionPolicy {
    pub revision: i64,
    pub mode: String,
    pub remind_before_days: i16,
    pub dunning_days: Vec<i16>,
    pub reminders:String,
}

impl SubscriptionPolicy {
    pub fn storefront_enabled(&self) -> bool {
        self.mode != "off"
    }

    pub fn autopay_allowed(&self) -> bool {
        self.mode == "autopay" && autopay_enabled()
    }
}

pub async fn load_policy(db: &sqlx::PgPool) -> SubscriptionPolicy {
    sqlx::query_as::<_, (i64, String, i16, Vec<i16>,String)>(
        "SELECT revision, mode, remind_before_days, dunning_days, reminders
         FROM subscription_policy WHERE id = 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .map(|(revision, mode, remind_before_days, dunning_days,reminders)| SubscriptionPolicy {
        reminders,
        revision,
        mode,
        remind_before_days,
        dunning_days,
    })
    .unwrap_or_else(|| SubscriptionPolicy {
        revision: 0,
        mode: "off".to_owned(),
        reminders:"off".into(),
        remind_before_days: 3,
        dunning_days: vec![1, 3, 5],
    })
}

pub fn policy_mode_label_ru(mode: &str) -> &'static str {
    match mode {
        "off" => "Отключены",
        "manual_only" => "Только ручное продление",
        "autopay" => "Автосписания разрешены",
        _ => "Только ручное продление",
    }
}

/// Neutralize spreadsheet formula injection and properly quote a CSV cell (RFC 4180).
pub fn csv_cell(raw: &str) -> String {
    let trimmed = raw.replace(['\r', '\n'], " ");
    let safe = match trimmed.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t') => format!("'{trimmed}"),
        _ => trimmed,
    };
    format!("\"{}\"", safe.replace('"', "\"\""))
}

/// Idempotently enqueue a buyer/author subscription lifecycle email notice.
pub async fn enqueue_notice(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    subscription_id: Uuid,
    invoice_id: Option<Uuid>,
    kind: &str,
    recipient_email: &str,
    subject: &str,
    body_text: &str,
    dedupe_key: &str,
) -> Result<()> {
    let email = recipient_email.trim();
    if email.len() < 5 || !email.contains('@') || email.chars().any(char::is_control) {
        return Ok(());
    }
    let _ = sqlx::query(
        "INSERT INTO subscription_notices
           (subscription_id, invoice_id, kind, recipient_email, subject, body_text, dedupe_key)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (dedupe_key) DO NOTHING",
    )
    .bind(subscription_id)
    .bind(invoice_id)
    .bind(kind)
    .bind(email)
    .bind(subject.chars().take(180).collect::<String>())
    .bind(body_text.chars().take(4000).collect::<String>())
    .bind(dedupe_key.chars().take(160).collect::<String>())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Schedule T-N upcoming renewal reminders and T+1/3/5 dunning reminders.
pub async fn schedule_upcoming_and_dunning_notices(state: &AppState) -> Result<()> {
    let policy = load_policy(&state.db).await;
    let base = state.config.primary_origin.as_str().trim_end_matches('/');

    let mut pushed_any = false;
    // Keep each bounded claim and its outbox writes atomic across replicas.
    // No network calls while subscription rows are locked.

    if matches!(policy.reminders.as_str(),"all"|"before") && policy.remind_before_days > 0 {
        let mut tx = state.db.begin().await?;
        let upcoming: Vec<(Uuid, Uuid, String, String, String, i64, String, bool, String)> = sqlx::query_as(
            "SELECT s.id, s.buyer_id, u.email, m.title, p.title, s.price_kopecks,
                    to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY'),
                    s.auto_renew,
                    'upcoming:' || s.id::text || ':' || to_char(s.current_period_end AT TIME ZONE 'UTC', 'YYYY-MM-DD')
             FROM module_subscriptions s
             JOIN module_subscription_plans p ON p.id = s.plan_id
             JOIN modules m ON m.id = s.module_id
             JOIN users u ON u.id = s.buyer_id
             WHERE s.status IN ('active', 'trialing')
               AND s.current_period_end > now()
               AND s.current_period_end <= now() + make_interval(days => $1)
               AND u.email IS NOT NULL AND u.email <> ''
               AND NOT EXISTS (
                 SELECT 1 FROM subscription_notices n
                 WHERE n.dedupe_key = 'upcoming:' || s.id::text || ':' || to_char(s.current_period_end AT TIME ZONE 'UTC', 'YYYY-MM-DD')
               )
             ORDER BY s.current_period_end
             LIMIT 32 FOR UPDATE OF s SKIP LOCKED",
        )
        .bind(policy.remind_before_days as i32)
        .fetch_all(&mut *tx)
        .await?;

        for (sub_id, buyer_id, email, m_title, p_title, price_k, end_date, auto_renew, key_row) in upcoming {
            let rub = format!("{}.{:02}", price_k / 100, (price_k % 100).abs());
            let subject = if auto_renew {
                format!("Скоро продление подписки «{m_title}» — {end_date}")
            } else {
                format!("Подписка «{m_title}» заканчивается {end_date}")
            };
            let action_line = if auto_renew {
                format!("Запланировано автоматическое списание {rub} ₽. Управлять или отключить автопродление можно в кабинете: {base}/account#subscriptions")
            } else {
                format!("Автопродление выключено. Чтобы не потерять доступ к обновлениям и поддержке, продлите вручную ({rub} ₽): {base}/account#subscriptions")
            };
            let push_body = if auto_renew {
                format!("Тариф «{p_title}» · запланировано списание {rub} ₽ ({end_date}).")
            } else {
                format!("Тариф «{p_title}» заканчивается {end_date}. Продлите на {rub} ₽ в кабинете.")
            };
            let body = format!(
                "Здравствуйте!\n\nТариф: {p_title} ({m_title})\nОкончание оплаченного периода: {end_date}\n{action_line}\n\nМир OpenCart"
            );
            enqueue_notice(&mut tx, sub_id, None, "upcoming_renewal", &email, &subject, &body, &key_row).await?;
            crate::services::notifications_hub::enqueue_subscription_tx(
                &mut tx,
                buyer_id,
                "info",
                &subject,
                &push_body,
                "/account#subscriptions",
                &key_row,
            )
            .await?;
            pushed_any = true;
        }
        tx.commit().await?;
    }

    if !matches!(policy.reminders.as_str(),"all"|"failures") || policy.dunning_days.is_empty(){
        if pushed_any { crate::services::web_push::wake_worker(); }
        return Ok(());
    }
    // Dunning follow-up notices (T+1 / T+3 / T+5) while past_due.
    let mut tx = state.db.begin().await?;
    let due_dunning: Vec<(Uuid, Uuid, Option<Uuid>, String, String, String, i64, i32, String)> = sqlx::query_as(
        "SELECT s.id, s.buyer_id,
                (SELECT i.id FROM subscription_invoices i WHERE i.subscription_id = s.id AND i.voided_at IS NULL AND i.period_start=s.current_period_end AND i.status IN ('failed', 'pending') ORDER BY i.created_at DESC LIMIT 1),
                u.email, m.title, p.title, s.price_kopecks, s.dunning_attempts,
                to_char(coalesce(s.grace_until, s.current_period_end) AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         WHERE s.status = 'past_due'
           AND s.dunning_attempts BETWEEN 0 AND $1 - 1
           AND s.next_dunning_at IS NOT NULL
           AND s.next_dunning_at <= now()
           AND (s.grace_until IS NULL OR s.grace_until > now())
           AND u.email IS NOT NULL AND u.email <> ''
         ORDER BY s.next_dunning_at
         LIMIT 24 FOR UPDATE OF s SKIP LOCKED",
    )
    .bind(policy.dunning_days.len() as i32)
    .fetch_all(&mut *tx)
    .await?;

    for (sub_id, buyer_id, inv_id, email, m_title, p_title, price_k, attempts, grace_date) in due_dunning {
        let next_step = attempts + 1;
        let rub = format!("{}.{:02}", price_k / 100, (price_k % 100).abs());
        let rel_href = inv_id
            .map(|id| format!("/subscriptions/invoices/{id}"))
            .unwrap_or_else(|| "/account#subscriptions".to_owned());
        let link = format!("{base}{rel_href}");
        let subject = format!("Требуется оплата подписки «{m_title}» (напоминание {next_step})");
        let body = format!(
            "Здравствуйте!\n\nНе удалось продлить подписку «{p_title}» ({m_title}) на сумму {rub} ₽.\nЛьготный доступ сохраняется до {grace_date}.\nОплатить вручную: {link}\n\nМир OpenCart"
        );
        let push_body = format!("Не удалось списать {rub} ₽ · доступ до {grace_date}. Оплатите счёт вручную.");
        let key = format!("dunning:{sub_id}:{inv_id:?}:{next_step}");
        if attempts<0 || attempts as usize >= policy.dunning_days.len(){continue}
        let days_gap:i32 = policy.dunning_days.get(next_step as usize).map(|d| i32::from(*d-policy.dunning_days[attempts as usize])).unwrap_or(0);
        enqueue_notice(&mut tx, sub_id, inv_id, "payment_failed", &email, &subject, &body, &key).await?;
        crate::services::notifications_hub::enqueue_subscription_tx(
            &mut tx,
            buyer_id,
            "warning",
            &subject,
            &push_body,
            &rel_href,
            &key,
        )
        .await?;
        if days_gap > 0 {
            sqlx::query(
                "UPDATE module_subscriptions SET dunning_attempts = $2, next_dunning_at = now() + make_interval(days => $3), updated_at = now() WHERE id = $1",
            )
            .bind(sub_id)
            .bind(next_step)
            .bind(days_gap)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE module_subscriptions SET dunning_attempts = $2, next_dunning_at = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(sub_id)
            .bind(next_step)
            .execute(&mut *tx)
            .await?;
        }
        pushed_any = true;
    }
    tx.commit().await?;
    if pushed_any {
        crate::services::web_push::wake_worker();
    }

    Ok(())
}

/// Deliver pending subscription email notices using the platform SMTP transport.
pub async fn dispatch_notices(state: &AppState) -> Result<()> {
    let Ok((smtp, from, _)) = super::mail::transport(&state.config.primary_origin) else {
        return Ok(());
    };
    let rows: Vec<(Uuid, String, String, String, i16)> = sqlx::query_as(
        "UPDATE subscription_notices
         SET attempts = attempts + 1,lease_until=now()+interval '10 minutes'
         WHERE id IN (
           SELECT id FROM subscription_notices
           WHERE state = 'pending' AND (lease_until IS NULL OR lease_until<now()) AND attempts < 5 AND (kind NOT IN ('upcoming_renewal','payment_failed') OR current_reminder(dedupe_key,NULL))
           ORDER BY created_at
           LIMIT 12
           FOR UPDATE SKIP LOCKED
         )
         RETURNING id, recipient_email, subject, body_text, attempts",
    )
    .fetch_all(&state.db)
    .await?;

    if rows.is_empty() {
        return Ok(());
    }
    let base = state.config.primary_origin.as_str().trim_end_matches('/');
    let invoice_prefix = format!(" {base}/subscriptions/invoices/");
    let smtp_ref = &smtp;
    let invoice_prefix_ref = &invoice_prefix;
    futures_util::stream::iter(rows.into_iter().map(|(id, to_addr, subject, body_text, attempts)| {
        let smtp = smtp_ref;
        let from = from.clone();
        let invoice_prefix = invoice_prefix_ref;
        async move {
            let Ok(to_mailbox) = to_addr.parse::<lettre::message::Mailbox>() else {
                let _ = sqlx::query(
                    "UPDATE subscription_notices SET state = 'skipped', last_error = 'Invalid recipient email' WHERE id = $1",
                )
                .bind(id)
                .execute(&state.db)
                .await;
                return;
            };
            let full_body = body_text.replace(" /subscriptions/invoices/", invoice_prefix);
            let built = lettre::Message::builder()
                .from(from)
                .to(to_mailbox)
                .subject(subject)
                .body(full_body);
            let Ok(msg) = built else {
                let _ = sqlx::query(
                    "UPDATE subscription_notices SET state = 'failed', last_error = 'Message build failed' WHERE id = $1",
                )
                .bind(id)
                .execute(&state.db)
                .await;
                return;
            };
            match lettre::AsyncTransport::send(smtp, msg).await {
                Ok(_) => {
                    let _ = sqlx::query(
                        "UPDATE subscription_notices SET state = 'sent', sent_at = now(), last_error = '' WHERE id = $1",
                    )
                    .bind(id)
                    .execute(&state.db)
                    .await;
                }
                Err(err) => {
                    let clean: String = err.to_string().chars().take(240).collect();
                    let next_state = if attempts >= 5 { "failed" } else { "pending" };
                    let _ = sqlx::query(
                        "UPDATE subscription_notices SET state = $2, last_error = $3 WHERE id = $1",
                    )
                    .bind(id)
                    .bind(next_state)
                    .bind(&clean)
                    .execute(&state.db)
                    .await;
                }
            }
        }
    }))
    .buffer_unordered(4)
    .collect::<Vec<()>>()
    .await;
    Ok(())
}
