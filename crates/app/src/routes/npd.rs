use super::{
    auth::AdminSession,
    payout_treasury::{account_digest, reference},
    payouts::{bad, strong},
};
use crate::{
    error::{AppError, HtmlTemplate},
    state::AppState,
};
use axum::{
    Form, Json,
    body::Bytes,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const HOME: &str = "/admin/payouts/npd-register";
type Tx<'a> = Transaction<'a, Postgres>;

fn ready_secret(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty() && !v.contains("replace_me"))
}
pub(super) fn kkt_ready() -> bool {
    ready_secret("NPD_KKT_PUBLIC_ID").is_some() && ready_secret("NPD_KKT_API_SECRET").is_some()
}

pub(super) fn acquiring(s: &AppState) -> Option<(String, String)> {
    let public = ready_secret("NPD_ACQUIRING_PUBLIC_ID")?;
    let secret = ready_secret("NPD_ACQUIRING_API_SECRET")?;
    (public != s.config.cloudpayments_public_id
        && public != s.config.cloudpayments_retired_test_public_id
        && secret != s.config.cloudpayments_api_secret
        && secret != s.config.cloudpayments_retired_test_secret
        && ready_secret("NPD_KKT_API_SECRET").as_ref() != Some(&secret))
    .then_some((public, secret))
}

pub(super) fn card_ready(s: &AppState) -> bool {
    s.config.primary_origin.scheme() == "https" && kkt_ready() && acquiring(s).is_some()
}

#[derive(sqlx::FromRow)]
pub(super) struct Pilot {
    id: Uuid,
    seller_inn: String,
    card_buyer: Uuid,
    invoice_buyer: Uuid,
    invoice_inn: String,
}
impl Pilot {
    pub(super) fn card(&self, buyer: Uuid) -> bool {
        self.card_buyer == buyer && kkt_ready()
    }
    pub(super) fn invoice(&self, buyer: Uuid) -> bool {
        self.invoice_buyer == buyer
    }
    pub(super) fn accepts_company(&self, buyer: Uuid, inn: &str) -> bool {
        self.invoice(buyer) && self.invoice_inn == inn
    }
}

pub(super) async fn pilot(
    conn: impl sqlx::PgExecutor<'_>,
    module: Uuid,
) -> sqlx::Result<Option<Pilot>> {
    sqlx::query_as("SELECT p.id,s.inn AS seller_inn,p.card_buyer,p.invoice_buyer,p.invoice_inn
        FROM npd_pilots p JOIN seller_profiles s ON s.user_id=p.seller_id JOIN modules m ON m.id=p.module_id AND m.seller_id=s.user_id
        WHERE p.module_id=$1 AND p.closed_at IS NULL AND s.tax_regime='npd' AND s.selling_state IN ('active','grace_period') AND commerce_allowed(s.user_id,0)")
        .bind(module).fetch_optional(conn).await
}

pub(super) async fn existing(tx: &mut Tx<'_>, p: &Pilot, kind: &str) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT order_id FROM npd_orders WHERE pilot_id=$1 AND kind=$2")
        .bind(p.id)
        .bind(kind)
        .fetch_optional(&mut **tx)
        .await
}

pub(super) async fn freeze(
    tx: &mut Tx<'_>,
    p: &Pilot,
    order: Uuid,
    kind: &str,
    buyer: Option<&crate::services::elba::Company>,
    agreement: Uuid,
    bank_name: &str,
    bank: &crate::services::elba::Bank,
) -> Result<(), AppError> {
    let source = account_digest(&bank.bik, &bank.account)?;
    let authorised: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM npd_pilots
        WHERE id=$1 AND closed_at IS NULL FOR SHARE)",
    )
    .bind(p.id)
    .fetch_one(&mut **tx)
    .await?;
    if !authorised {
        return Err(bad("Пилот закрыт."));
    }
    sqlx::query("INSERT INTO npd_orders(order_id,pilot_id,kind,buyer_inn,buyer_name,seller_inn,seller_agreement,account_digest,bank,source_bik,source_account)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(order).bind(p.id).bind(kind).bind(buyer.map(|v| &v.inn)).bind(buyer.map(|v| &v.name))
        .bind(&p.seller_inn).bind(agreement).bind(source).bind(bank_name).bind(&bank.bik).bind(&bank.account)
        .execute(&mut **tx).await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Enroll {
    module: Uuid,
    card_buyer: Uuid,
    invoice_buyer: Uuid,
    invoice_inn: String,
    exemption_ref: String,
    acquiring_ref: String,
}
pub async fn open(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Enroll>,
) -> Result<Redirect, AppError> {
    let acquiring_ref = trusted_ref(&f.acquiring_ref)?;
    let inn = f.invoice_inn.trim();
    if crate::services::commission::validate_inn_checksum(inn).is_err()
        || !reference(&f.exemption_ref)
        || f.exemption_ref.trim().len() < 4
    {
        return Err(bad(
            "Укажите подтверждённый ИНН покупателя и ссылку на основание безнала без ККТ.",
        ));
    }
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let seller:Uuid=sqlx::query_scalar("SELECT m.seller_id FROM modules m JOIN seller_profiles p ON p.user_id=m.seller_id
        JOIN users c ON c.id=$2 JOIN users b ON b.id=$3 WHERE m.id=$1 AND m.status='published' AND m.checkout_ready
          AND NOT m.is_demo AND NOT m.is_free AND m.price_kopecks>0 AND m.protection_type='none' AND m.activation_sku IS NULL
          AND p.tax_regime='npd' AND p.legal_type IN ('ip','self_employed_npd') AND p.inn<>$4
          AND c.email_verified_at IS NOT NULL AND b.email_verified_at IS NOT NULL
          AND NOT c.is_anonymized AND NOT b.is_anonymized
          AND c.id<>m.seller_id AND b.id<>m.seller_id AND commerce_allowed(p.user_id,0) FOR UPDATE OF p")
        .bind(f.module).bind(f.card_buyer).bind(f.invoice_buyer).bind(inn).fetch_optional(&mut *tx).await?
        .ok_or_else(||bad("Проверьте модуль, договор, статус НПД и подтверждённые кабинеты покупателей."))?;
    if crate::services::esignature::seller_agreement(&mut *tx, seller, false)
        .await?
        .is_none()
    {
        return Err(bad("Нужен действующий агентский договор."));
    }
    if !super::downloads::verify_current_release(&s, f.module).await? {
        return Err(bad("Проверьте архив модуля."));
    }
    if !card_ready(&s) {
        return Err(bad(
            "Подключите отдельный терминал без авточеков и отдельную агентскую ККТ.",
        ));
    }
    let settings = crate::services::elba::checkout_settings(&s)
        .await?
        .filter(|s| !s.test && s.can_invoice() && s.bank().is_some())
        .ok_or_else(|| bad("Подключите счета Эльбы."))?;
    if !crate::services::elba::billing_profile(&s.db, f.module, &settings)
        .await?
        .is_some_and(|b| b.sale_legal_model == "agent")
        || crate::services::payouts::route(&mut *tx, seller, true)
            .await?
            .mode
            != "operating"
    {
        return Err(bad("Согласуйте агентскую модель Эльбы и расчётный счёт."));
    }
    let inserted=sqlx::query("INSERT INTO npd_pilots(module_id,seller_id,card_buyer,invoice_buyer,invoice_inn,exemption_ref,opened_by,acquiring_ref)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING")
        .bind(f.module).bind(seller).bind(f.card_buyer).bind(f.invoice_buyer).bind(inn).bind(f.exemption_ref.trim()).bind(a.user_id).bind(acquiring_ref)
        .execute(&mut *tx).await?.rows_affected();
    if inserted != 1 {
        return Err(bad("Другой пилот уже открыт."));
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
pub async fn close(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    sqlx::query("UPDATE npd_pilots SET closed_at=now() WHERE closed_at IS NULL")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

// Signed acquiring timestamps use UTC. A missing stamp leaves the period
// unresolved until the operator supplies the provider's source document.
pub(super) fn provider_time(raw: Option<&str>) -> Option<String> {
    use time::{
        OffsetDateTime, PrimitiveDateTime, format_description::well_known::Rfc3339,
        macros::format_description,
    };
    let raw = raw?;
    let stamp = OffsetDateTime::parse(raw, &Rfc3339).ok().or_else(|| {
        PrimitiveDateTime::parse(
            raw,
            format_description!("[year]-[month]-[day] [hour]:[minute]:[second]"),
        )
        .ok()
        .map(PrimitiveDateTime::assume_utc)
    })?;
    (stamp <= OffsetDateTime::now_utc() + time::Duration::minutes(1))
        .then(|| stamp.format(&Rfc3339).ok())
        .flatten()
}

pub(super) async fn payment(
    tx: &mut Tx<'_>,
    id: Uuid,
    reference: &str,
    stamp: Option<&str>,
) -> Result<(), AppError> {
    if let Some(stamp) = provider_time(stamp) {
        sqlx::query("INSERT INTO npd_collections(order_id,received_at,source,reference)
           SELECT n.order_id,$2::text::timestamptz,'cloud_webhook',$3 FROM npd_orders n JOIN orders o ON o.id=n.order_id
           WHERE n.order_id=$1 AND n.kind='b2c_individual' AND $2::text::timestamptz>=o.created_at-interval '1 second'
           ON CONFLICT DO NOTHING")
           .bind(id).bind(stamp).bind(reference).execute(&mut **tx).await?;
    }
    // Only at collection, in the same transaction as the buyer job and grant.
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM npd_orders WHERE order_id=$1)")
        .bind(id).fetch_one(&mut **tx).await? {
        sqlx::query("SELECT queue_sale_fee($1)").bind(id).execute(&mut **tx).await?;
    }
    queue_check(tx, id, "sale", "Income", None).await
}

pub(super) async fn queue_check(
    tx: &mut Tx<'_>,
    id: Uuid,
    operation: &str,
    kind: &str,
    amount: Option<i64>,
) -> Result<(), AppError> {
    let Some((total,buyer,fiscal))=sqlx::query_as::<_,(i64,Uuid,Value)>("SELECT o.total_kopecks,o.buyer_id,o.fiscal_receipt_payload FROM orders o
        JOIN cloudpayments_orders p ON p.order_id=o.id AND p.fiscal_source='npd_kkt' WHERE o.id=$1 AND NOT p.is_test")
        .bind(id).fetch_optional(&mut **tx).await? else { return Ok(()) };
    let sum = amount.unwrap_or(total);
    let fiscal = if amount.is_some() {
        super::cloud_refunds::refund_snapshot(&fiscal, total, sum)?
    } else {
        fiscal
    };
    let task = Uuid::now_v7();
    let payload = json!({"Inn":crate::services::elba::ISSUER_INN,"Type":kind,"InvoiceId":task,"AccountId":buyer,
        "CustomerReceipt":fiscal["cloudpayments"]["customerReceipt"]});
    sqlx::query("INSERT INTO npd_receipt_jobs(id,order_id,operation,amount,kind,body) VALUES($1,$2,$3,$4,$5,$6)
        ON CONFLICT(order_id,operation) DO NOTHING")
        .bind(task).bind(id).bind(operation).bind(sum).bind(kind).bind(payload).execute(&mut **tx).await?;
    Ok(())
}

pub async fn receipt(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    use super::cloud_checkout::{FiscalNotice, authenticate, reconcile_receipts, transaction_id};
    let Some(secret) = ready_secret("NPD_KKT_API_SECRET") else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    if !headers
        .get("content-hmac")
        .is_some_and(|sig| authenticate(secret.as_bytes(), &body, sig.as_bytes()))
    {
        return Err(AppError::Forbidden);
    }
    let notice: FiscalNotice =
        serde_urlencoded::from_bytes(&body).map_err(|_| bad("Некорректное уведомление ККТ."))?;
    let task = notice
        .invoice_id
        .ok_or_else(|| bad("Укажите номер задания ККТ."))?;
    let amount = super::seller_products::amount(&notice.amount)
        .filter(|v| *v > 0)
        .ok_or_else(|| bad("Некорректная сумма чека."))?;
    if notice.id.is_empty()
        || notice.id.len() > 120
        || notice.url.len() > 1000
        || !url::Url::parse(&notice.url).is_ok_and(|u| {
            u.scheme() == "https"
                && u.has_host()
                && u.username().is_empty()
                && u.password().is_none()
        })
        || [
            &notice.fiscal_number,
            &notice.document_number,
            &notice.fiscal_sign,
        ]
        .into_iter()
        .any(|n| !transaction_id(n))
    {
        return Err(bad("Проверьте фискальные реквизиты чека."));
    }
    let mut tx = s.db.begin().await?;
    // The payment and refund paths also lock orders first.
    let (order, buyer): (Uuid, Uuid) = sqlx::query_as(
        "SELECT o.id,o.buyer_id FROM orders o
        JOIN npd_receipt_jobs j ON j.order_id=o.id WHERE j.id=$1 FOR UPDATE OF o",
    )
    .bind(task)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let (operation,kind,expected,first,previous):(String,String,i64,bool,Option<String>)=
        sqlx::query_as("SELECT operation,kind,amount,first_attempt IS NOT NULL,receipt_id FROM npd_receipt_jobs WHERE id=$1 FOR UPDATE")
        .bind(task).fetch_one(&mut *tx).await?;
    if notice.inn.as_deref() != Some(crate::services::elba::ISSUER_INN)
        || !first
        || amount != expected
        || kind != notice.kind
        || notice.account_id.is_some_and(|id| id != buyer)
    {
        return Ok(StatusCode::CONFLICT.into_response());
    }
    if let Some(previous) = previous {
        let exact: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM cloudkassir_receipts
          WHERE id=$1 AND id=$2 AND fiscal_number=$3 AND document_number=$4 AND fiscal_sign=$5)",
        )
        .bind(previous)
        .bind(&notice.id)
        .bind(&notice.fiscal_number)
        .bind(&notice.document_number)
        .bind(&notice.fiscal_sign)
        .fetch_one(&mut *tx)
        .await?;
        return Ok(if exact {
            Json(json!({"code":0})).into_response()
        } else {
            StatusCode::CONFLICT.into_response()
        });
    }
    let refund = operation.strip_prefix("cloud:");
    let inserted=sqlx::query("INSERT INTO cloudkassir_receipts(id,order_id,kind,amount_kopecks,fiscal_number,document_number,
        fiscal_sign,receipt_url,source,confirmed_at,refund_transaction_id)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,'npd_kkt',now(),$9) ON CONFLICT DO NOTHING")
        .bind(&notice.id).bind(order).bind(kind).bind(amount).bind(&notice.fiscal_number)
        .bind(&notice.document_number).bind(&notice.fiscal_sign).bind(&notice.url).bind(refund)
        .execute(&mut *tx).await?.rows_affected();
    if inserted != 1 {
        return Ok(StatusCode::CONFLICT.into_response());
    }
    sqlx::query("UPDATE npd_receipt_jobs SET state='confirmed',receipt_id=$2 WHERE id=$1")
        .bind(task)
        .bind(notice.id)
        .execute(&mut *tx)
        .await?;
    reconcile_receipts(&mut tx, order).await?;
    tx.commit().await?;
    Ok(Json(json!({"code":0})).into_response())
}

async fn process_checks(s: &AppState) -> Result<(), AppError> {
    let (Some(public), Some(secret)) = (
        ready_secret("NPD_KKT_PUBLIC_ID"),
        ready_secret("NPD_KKT_API_SECRET"),
    ) else {
        return Ok(());
    };
    // CloudKassir holds its request key for one hour. Unknown results outside
    // this window require provider reconciliation with the original key.
    sqlx::query(
        "UPDATE npd_receipt_jobs SET state='review' WHERE state IN ('sending','accepted')
        AND first_attempt<now()-interval '45 minutes'",
    )
    .execute(&s.db)
    .await?;
    for _ in 0..16 {
        let job:Option<(Uuid,Value)>=sqlx::query_as("WITH next AS (
            SELECT j.id FROM npd_receipt_jobs j WHERE j.state IN ('queued','sending') AND j.next_attempt<=now()
            AND (j.first_attempt IS NULL OR j.first_attempt>now()-interval '44 minutes')
            AND (j.kind='Income' OR EXISTS(SELECT FROM npd_receipt_jobs sale
              WHERE sale.order_id=j.order_id AND sale.operation='sale' AND sale.state='confirmed'))
            ORDER BY j.next_attempt,j.id LIMIT 1 FOR UPDATE SKIP LOCKED)
            UPDATE npd_receipt_jobs j SET state='sending',first_attempt=coalesce(first_attempt,now()),
              next_attempt=now()+interval '2 minutes' FROM next WHERE j.id=next.id RETURNING j.id,j.body")
            .fetch_optional(&s.db).await?;
        let Some((id, body)) = job else { break };
        let response = async {
            s.http
                .post("https://api.cloudpayments.ru/kkt/receipt")
                .basic_auth(&public, Some(&secret))
                .header("X-Request-ID", id.to_string())
                .timeout(std::time::Duration::from_secs(12))
                .json(&body)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await
        }
        .await;
        let status = match response {
            Ok(data) if data["Success"] == true => "accepted",
            Ok(data) if data["Success"] == false => "review",
            _ => continue,
        };
        sqlx::query("UPDATE npd_receipt_jobs SET state=$2 WHERE id=$1 AND state='sending'")
            .bind(id)
            .bind(status)
            .execute(&s.db)
            .await?;
    }
    Ok(())
}

pub async fn worker(s: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(15));
    let mut draft_ticks = 0;
    loop {
        ticker.tick().await;
        if let Err(error) = process_checks(&s).await {
            tracing::warn!(%error,"Error processing NPD receipt queue");
        }
        if draft_ticks==0 && let Err(error)=sqlx::query("INSERT INTO npd_month_drafts(seller_id,period)
            SELECT DISTINCT seller_id,period FROM npd_tax_positions
            WHERE period<date_trunc('month',now() AT TIME ZONE 'Europe/Moscow')::date ON CONFLICT DO NOTHING")
            .execute(&s.db).await {
            tracing::warn!(%error,"Error processing NPD monthly drafts");
        }
        if draft_ticks==0 && let Err(error)=sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target)
            SELECT 'npd-month:'||d.seller_id::text||':'||d.period::text,'НПД · Проверьте незакрытые операции за '||to_char(d.period,'MM.YYYY'),
                '/admin/payouts/npd-register' FROM npd_month_drafts d
            WHERE (d.period+interval '1 month'+interval '5 days')::date<=(now() AT TIME ZONE 'Europe/Moscow')::date
            AND EXISTS(SELECT FROM npd_tax_events e WHERE e.seller_id=d.seller_id AND e.period=d.period AND e.status<>'confirmed')
            ON CONFLICT DO NOTHING").execute(&s.db).await {
            tracing::warn!(%error,"Error processing NPD deadline reminders");
        }
        draft_ticks = (draft_ticks + 1) % 240;
    }
}

#[derive(Deserialize)]
pub struct Funding {
    posting: Uuid,
    orders: String,
    evidence: String,
}

fn trusted_ref(raw: &str) -> Result<&str, AppError> {
    let value = raw.trim();
    if value.len() < 4 || !reference(value) {
        return Err(bad("Укажите ссылку или номер сверочного документа."));
    }
    Ok(value)
}

#[derive(sqlx::FromRow)]
struct Posting {
    bank: String,
    source_digest: String,
    direction: String,
    amount: i64,
    document: Option<Uuid>,
    counterparty_inn: Option<String>,
    counterparty_digest: Option<String>,
}

async fn booked(tx: &mut Tx<'_>, posting: Uuid) -> Result<Posting, AppError> {
    sqlx::query_as(
        "SELECT bank,source_digest,direction,amount,document,counterparty_inn,counterparty_digest
        FROM payout_bank_postings WHERE id=$1 AND beneficiary=''",
    )
    .bind(posting)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| bad("Движение по расчётному счёту не найдено. Загрузите выписку."))
}

#[derive(sqlx::FromRow)]
struct Fundable {
    kind: String,
    status: String,
    total_kopecks: i64,
    buyer_inn: Option<String>,
    account_digest: String,
    bank: String,
}

// One immutable bank credit may cover several acquiring operations. Every
// constituent sale must be identified, including the fee withheld by the acquirer.
pub async fn fund(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Funding>,
) -> Result<Redirect, AppError> {
    let evidence = trusted_ref(&f.evidence)?;
    let mut lines = std::collections::BTreeMap::new();
    for line in f.orders.lines().filter(|v| !v.trim().is_empty()) {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [id, fee, rest @ ..] = fields.as_slice() else {
            return Err(bad(
                "Строка должна содержать номер заказа и комиссию в рублях.",
            ));
        };
        let id = Uuid::parse_str(id).map_err(|_| bad("Проверьте номер заказа."))?;
        let fee = crate::services::payouts::nonnegative_rubles(fee)
            .ok_or_else(|| bad("Проверьте комиссию эквайринга."))?;
        let stamp = match rest {
            [] => None,
            [value] => Some(
                provider_time(Some(value))
                    .ok_or_else(|| bad("Дата приёма средств должна быть в RFC 3339."))?,
            ),
            _ => return Err(bad("Лишние поля в строке сверки.")),
        };
        if lines.insert(id, (fee, stamp)).is_some() || lines.len() > 100 {
            return Err(bad("Проверьте повторы и число строк."));
        }
    }
    if lines.is_empty() {
        return Err(bad("Добавьте хотя бы один заказ."));
    }
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let posting = booked(&mut tx, f.posting).await?;
    if posting.direction != "credit" {
        return Err(bad("Выберите поступление на расчётный счёт."));
    }
    let request = serde_json::to_string(&(evidence, &lines))
        .map_err(|_| bad("Не удалось прочитать строки сверки."))?;
    let digest = crate::services::signature_crypto::sha256(request.as_bytes());
    let saved = sqlx::query(
        "INSERT INTO npd_settlement_batches(posting_id,evidence,actor,request_digest)
        VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(f.posting)
    .bind(evidence)
    .bind(a.user_id)
    .bind(&digest)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if saved == 0 {
        let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM npd_settlement_batches WHERE posting_id=$1 AND request_digest=$2)")
            .bind(f.posting).bind(digest).fetch_one(&mut *tx).await?;
        return if same {
            Ok(Redirect::to(HOME))
        } else {
            Err(bad("Проводка уже сверена по другому реестру."))
        };
    }
    let mut net = 0_i64;
    for (id, (fee, stamp)) in &lines {
        let row: Fundable = sqlx::query_as(
            "SELECT n.kind,o.status,o.total_kopecks,n.buyer_inn,n.account_digest,n.bank
            FROM npd_orders n JOIN orders o ON o.id=n.order_id WHERE o.id=$1 AND n.pilot_id IS NOT NULL FOR UPDATE OF o",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
        if row.account_digest != posting.source_digest
            || row.bank != posting.bank
            || *fee >= row.total_kopecks
        {
            return Err(bad("Проверьте банк, счёт и комиссию заказа."));
        }
        let company = row.kind == "b2b_entity";
        if company {
            if lines.len() != 1
                || *fee != 0
                || stamp.is_some()
                || posting.document != Some(*id)
                || posting.counterparty_inn != row.buyer_inn
                || posting.counterparty_digest.is_none()
                || !matches!(row.status.as_str(), "pending" | "paid")
            {
                return Err(bad(
                    "Для безнала требуется одна проводка с ИНН покупателя, его счётом и номером заказа.",
                ));
            }
            let invoice: String = sqlx::query_scalar(
                "SELECT provider_id FROM elba_documents WHERE order_id=$1 AND kind='bill'
                    AND provider_id IS NOT NULL AND status='issued'",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| bad("Сначала выпустите счёт в Эльбе."))?;
            sqlx::query("UPDATE business_orders SET amount_received=$2,reconciliation='verified',reconciliation_reason='' WHERE order_id=$1 AND NOT is_test")
                .bind(id).bind(row.total_kopecks).execute(&mut *tx).await?;
            if row.status == "pending" {
                super::cloud_checkout::complete_payment(
                    &s,
                    &mut tx,
                    *id,
                    &format!("elba:{invoice}"),
                    false,
                    "not_required",
                )
                .await?;
            }
        } else if !matches!(row.status.as_str(), "paid" | "refunded") {
            return Err(bad("Начисление по карте ждёт подтверждения оплаты."));
        }
        let collected:bool=sqlx::query_scalar("WITH added AS (
          INSERT INTO npd_collections(order_id,received_at,source,reference)
          SELECT o.id,CASE WHEN $3 THEN p.booked_at ELSE $4::text::timestamptz END,
                 CASE WHEN $3 THEN 'bank_statement' ELSE 'acquirer_report' END,
                 CASE WHEN $3 THEN p.operation ELSE $5 END
          FROM orders o CROSS JOIN payout_bank_postings p WHERE o.id=$1 AND p.id=$2
          AND CASE WHEN $3 THEN (p.booked_at AT TIME ZONE 'Europe/Moscow')::date >= (o.created_at AT TIME ZONE 'Europe/Moscow')::date
              ELSE $4::text::timestamptz BETWEEN o.created_at-interval '1 second' AND p.booked_at+interval '1 day' END
          ON CONFLICT DO NOTHING RETURNING order_id)
          SELECT EXISTS(SELECT FROM added) OR EXISTS(SELECT FROM npd_collections c JOIN payout_bank_postings p ON p.id=$2
              WHERE c.order_id=$1 AND c.received_at<=p.booked_at+interval '1 day')")
          .bind(id).bind(f.posting).bind(company).bind(stamp.as_deref()).bind(evidence).fetch_one(&mut *tx).await?;
        if !collected {
            return Err(bad(
                "Укажите подтверждённую дату приёма денег от покупателя.",
            ));
        }
        net = net
            .checked_add(row.total_kopecks - *fee)
            .ok_or_else(|| bad("Проверьте итог поступления."))?;
        let added = sqlx::query(
            "INSERT INTO npd_settlement_items(order_id,posting_id,gross,acquiring_fee)
            VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(f.posting)
        .bind(row.total_kopecks)
        .bind(fee)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(bad("Заказ уже связан с другой банковской проводкой."));
        }
    }
    if net != posting.amount {
        return Err(bad(
            "Продажи за вычетом комиссии должны совпасть с суммой проводки.",
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

#[derive(Deserialize)]
pub struct Refund {
    order: Uuid,
    posting: Uuid,
    evidence: String,
}
pub async fn bank_refund(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Refund>,
) -> Result<Redirect, AppError> {
    let evidence = trusted_ref(&f.evidence)?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let posting = booked(&mut tx, f.posting).await?;
    sqlx::query("SELECT id FROM orders WHERE id=$1 FOR UPDATE")
        .bind(f.order)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let data:Option<(i64,i64)>=sqlx::query_as("SELECT o.total_kopecks,
        coalesce((SELECT sum(r.amount_kopecks) FROM marketplace_refund_operations r WHERE r.order_id=o.id),0)::bigint
        FROM npd_orders n JOIN orders o ON o.id=n.order_id JOIN npd_settlement_items x ON x.order_id=o.id
        JOIN payout_bank_postings original ON original.id=x.posting_id JOIN payout_bank_postings debit ON debit.id=$2
        WHERE n.order_id=$1 AND n.kind='b2b_entity' AND o.status='paid'
           AND debit.direction='debit' AND debit.document=o.id AND debit.bank=n.bank AND debit.source_digest=n.account_digest
           AND debit.booked_at>=original.booked_at AND debit.counterparty_inn=n.buyer_inn
           AND debit.counterparty_digest=original.counterparty_digest
           AND NOT EXISTS(SELECT FROM payout_statement_matches WHERE posting_id=debit.id)
        FOR UPDATE OF o")
        .bind(f.order).bind(f.posting).fetch_optional(&mut *tx).await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM npd_bank_refunds WHERE posting_id=$1 AND order_id=$2)",
    )
    .bind(f.posting)
    .bind(f.order)
    .fetch_one(&mut *tx)
    .await?
    {
        return Ok(Redirect::to(HOME));
    }
    let Some((total, old)) = data else {
        return Err(bad(
            "Сверьте проводку возврата, реквизиты покупателя и исходную оплату.",
        ));
    };
    let sum = old
        .checked_add(posting.amount)
        .filter(|v| *v <= total)
        .ok_or_else(|| bad("Возврат превышает остаток заказа."))?;
    sqlx::query("INSERT INTO npd_bank_refunds(posting_id,order_id,amount_kopecks,evidence,actor) VALUES($1,$2,$3,$4,$5)")
        .bind(f.posting).bind(f.order).bind(posting.amount).bind(evidence).bind(a.user_id).execute(&mut *tx).await?;
    let reference = format!("bank:{}", f.posting);
    super::cloud_checkout::apply_agent_refund(
        &mut tx,
        f.order,
        &reference,
        posting.amount,
        old,
        sum,
        total,
    )
    .await?;
    if sum == total {
        sqlx::query("UPDATE orders SET status='refunded' WHERE id=$1")
            .bind(f.order)
            .execute(&mut *tx)
            .await?;
        super::cloud_checkout::activation_events(&s, &mut tx, f.order, "revoke").await?;
        sqlx::query("UPDATE modules m SET sales_count=greatest(0,sales_count-i.qty) FROM order_items i WHERE m.id=i.module_id AND i.order_id=$1")
            .bind(f.order).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE business_orders SET reconciliation_reason='Возврат по выписке. Проверьте закрывающие документы.'
        WHERE order_id=$1").bind(f.order).execute(&mut *tx).await?;
    sqlx::query("UPDATE elba_documents SET status='cancelled',updated_at=now(),detail='Возврат по выписке. Проверьте закрывающие документы.'
            WHERE order_id=$1 AND kind<>'bill' AND status IN ('queued','approval','failed')")
        .bind(f.order).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

#[derive(Deserialize)]
pub struct RefundDate {
    transaction: String,
    occurred: String,
    evidence: String,
}
pub async fn date_refund(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<RefundDate>,
) -> Result<Redirect, AppError> {
    let evidence = trusted_ref(&f.evidence)?;
    let stamp = provider_time(Some(&f.occurred))
        .ok_or_else(|| bad("Укажите подтверждённое время возврата в RFC 3339."))?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let inserted=sqlx::query("INSERT INTO npd_refund_dates(transaction_id,occurred_at,evidence,actor)
        SELECT f.transaction_id,$2::text::timestamptz,$3,$4 FROM cloudpayments_refunds f JOIN npd_collections c USING(order_id)
        WHERE f.transaction_id=$1 AND f.occurred_at IS NULL AND $2::text::timestamptz>=c.received_at
        ON CONFLICT DO NOTHING")
        .bind(f.transaction).bind(stamp).bind(evidence).bind(a.user_id).execute(&mut *tx).await?.rows_affected();
    if inserted != 1 {
        return Err(bad(
            "Проверьте номер возврата и исходную операцию. Дату можно указать один раз.",
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

#[derive(Deserialize)]
pub struct Evidence {
    order: Uuid,
    operation: String,
    evidence: String,
}
pub async fn fns(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Evidence>,
) -> Result<Redirect, AppError> {
    let evidence = trusted_ref(&f.evidence)?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let inserted=sqlx::query("INSERT INTO npd_fns_evidence(order_id,operation,method,evidence,actor)
        SELECT order_id,operation,CASE status WHEN 'manual' THEN 'manual' ELSE 'kkt' END,$3,$4 FROM npd_tax_events
        WHERE order_id=$1 AND operation=$2 AND status IN ('manual','fns_check') ON CONFLICT DO NOTHING")
        .bind(f.order).bind(&f.operation).bind(evidence).bind(a.user_id).execute(&mut *tx).await?.rows_affected();
    if inserted == 0
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM npd_fns_evidence
        WHERE order_id=$1 AND operation=$2 AND evidence=$3)",
        )
        .bind(f.order)
        .bind(&f.operation)
        .bind(evidence)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(bad(
            "Проверьте статус операции и уникальность подтверждения ФНС.",
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

type Summary = (String, i16, String, String, i64, i64, i64, i64, i64, i64);
type Event = (
    String,
    String,
    i16,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
);
async fn summaries(s: &AppState, seller: Option<Uuid>) -> Result<Vec<Summary>, AppError> {
    Ok(sqlx::query_as("SELECT period::text,rate,coalesce(buyer_inn,''),coalesce(max(nullif(btrim(buyer_name),'')),''),sum(line_total_kopecks)::bigint,sum(refunded)::bigint,
        sum(line_total_kopecks-refunded)::bigint,sum(fee_after_refund)::bigint,sum(remaining)::bigint,
        count(*) FILTER(WHERE needs_attention) FROM (
        SELECT p.*,v.fee_after_refund,v.remaining,EXISTS(SELECT FROM npd_tax_events e WHERE e.item_id=p.item_id
              AND e.status<>'confirmed') AS needs_attention FROM npd_tax_positions p JOIN payout_reportable_sales v ON v.item_id=p.item_id
        WHERE p.period IS NOT NULL AND ($1::uuid IS NULL OR p.seller_id=$1)) lines
        GROUP BY period,rate,buyer_inn ORDER BY period DESC,rate,buyer_inn LIMIT 100")
        .bind(seller).fetch_all(&s.db).await?)
}

async fn events(
    s: &AppState,
    seller: Option<Uuid>,
    period: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Event>, AppError> {
    Ok(sqlx::query_as("SELECT e.order_id::text,coalesce(e.period::text,''),e.rate,coalesce(e.buyer_inn,''),btrim(coalesce(p.buyer_name,'')),
        e.operation,coalesce(to_char(e.movement_at AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD HH24:MI:SS'),''),
        e.amount,e.status,coalesce((SELECT i.instruction_id::text FROM payout_allocations i
                  JOIN payout_instruction_status a ON a.id=i.instruction_id AND a.state='executed'
                  JOIN npd_tax_positions p2 ON p2.item_id=i.item_id WHERE p2.item_id=e.item_id ORDER BY i.instruction_id DESC LIMIT 1),'')
        FROM npd_tax_events e JOIN npd_tax_positions p ON p.item_id=e.item_id
        WHERE ($1::uuid IS NULL OR e.seller_id=$1) AND ($2::text IS NULL OR e.period=$2::text::date)
        ORDER BY e.period DESC NULLS FIRST,e.order_id,e.operation NOT LIKE 'sale%',e.movement_at NULLS LAST,e.operation LIMIT $3")
        .bind(seller).bind(period).bind(limit).fetch_all(&s.db).await?)
}

pub async fn admin(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Response, AppError> {
    use miropencart_templates::AdminNpdRegister;
    super::payouts::owner(a)?;
    let pilot: Option<(String, String, String)> = sqlx::query_as(
        "SELECT p.id::text,m.title,m.slug FROM npd_pilots p
        JOIN modules m ON m.id=p.module_id WHERE p.closed_at IS NULL",
    )
    .fetch_optional(&s.db)
    .await?;
    let modules=sqlx::query_as("SELECT m.id::text,m.title FROM modules m JOIN seller_profiles p ON p.user_id=m.seller_id
        WHERE p.tax_regime='npd' AND p.verified_at IS NOT NULL AND m.status='published' AND m.checkout_ready
          AND NOT m.is_demo AND NOT m.is_free AND m.price_kopecks>0 AND m.protection_type='none' AND m.activation_sku IS NULL
        ORDER BY m.title").fetch_all(&s.db).await?;
    let (summaries, events) =
        tokio::try_join!(summaries(&s, None), events(&s, None, None, Some(200)))?;
    let postings = sqlx::query_as(
        "SELECT m.id::text,m.bank,m.direction,m.amount,
        to_char(m.booked_at AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD'),coalesce(m.document::text,'')
        FROM payout_bank_postings m WHERE m.beneficiary='' AND EXISTS(SELECT FROM npd_orders n
            WHERE n.pilot_id IS NOT NULL AND n.account_digest=m.source_digest AND n.bank=m.bank)
        AND NOT EXISTS(SELECT FROM npd_settlement_batches x WHERE x.posting_id=m.id)
        AND NOT EXISTS(SELECT FROM npd_bank_refunds x WHERE x.posting_id=m.id)
        ORDER BY booked_at DESC LIMIT 100",
    )
    .fetch_all(&s.db)
    .await?;
    let settlements = sqlx::query_as(
        "SELECT event,reference::text,seller_id::text,coalesce(doc_version,''),
                coalesce(to_char(event_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
                amount,status FROM npd_settlement_events
         ORDER BY event_at DESC NULLS FIRST,reference,event LIMIT 100",
    ).fetch_all(&s.db).await?;
    Ok(super::visitor::no_store(HtmlTemplate(AdminNpdRegister {
        settlements,
        offsets: offsets(&s,None).await?,
        pilot,
        modules,
        summaries,
        events,
        postings,
        kkt: kkt_ready(),
        acquiring: acquiring(&s).is_some(),
    })))
}

pub async fn author(
    State(s): State<AppState>,
    headers: HeaderMap,
    Extension(crate::i18n::ActiveLang(lang)): Extension<crate::i18n::ActiveLang>,
) -> Result<Response, AppError> {
    use miropencart_templates::AuthorNpdRegister;
    let seller = super::media::seller_id(&s, &headers).await?;
    let (summaries, events) = tokio::try_join!(
        summaries(&s, Some(seller)),
        events(&s, Some(seller), None, Some(200))
    )?;
    let drafts=sqlx::query_as("SELECT to_char(d.period,'YYYY-MM'),(d.period+interval '1 month'+interval '8 days')::date::text,
        count(*) FILTER(WHERE e.status<>'confirmed'),count(*) FILTER(WHERE e.status='manual')
        FROM npd_month_drafts d JOIN npd_tax_events e ON e.seller_id=d.seller_id AND e.period=d.period
        WHERE d.seller_id=$1 GROUP BY d.period ORDER BY d.period DESC LIMIT 36")
        .bind(seller).fetch_all(&s.db).await?;
    let legacy: i64=sqlx::query_scalar("SELECT count(*) FROM payout_sale_balances v JOIN seller_profiles sp ON sp.user_id=v.seller_id
        WHERE v.seller_id=$1 AND sp.tax_regime='npd' AND NOT EXISTS(SELECT FROM npd_lines n WHERE n.item_id=v.item_id)")
        .bind(seller).fetch_one(&s.db).await?;
    Ok(super::visitor::no_store(HtmlTemplate(AuthorNpdRegister {
        offsets: offsets(&s,Some(seller)).await?,
        lang,
        summaries,
        events,
        drafts,
        legacy,
    })))
}

#[derive(sqlx::FromRow)]
struct ExportLine {
    order_id: String,
    period: String,
    rate: i16,
    inn: String,
    buyer_name: String,
    operation: String,
    stamp: String,
    amount: i64,
    status: String,
    basis: i64,
    fee: Option<i64>,
    acquiring_fee: Option<i64>,
    author_net: Option<i64>,
    sent: i64,
}

/// RFC 4180 CSV escaping with spreadsheet formula-injection neutralization
/// for untrusted counterparty text (buyer organization names).
pub(crate) fn csv_safe_cell(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch })
        .collect();
    let trimmed_start = cleaned.trim_start_matches(|c: char| c.is_whitespace() && c != '\t');
    let neutralized = if trimmed_start
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t'))
    {
        format!("'{cleaned}")
    } else {
        cleaned
    };
    if neutralized.contains([',', '"', ';', '\t']) || neutralized.starts_with('\'') {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized
    }
}

pub async fn export(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(month): Path<String>,
) -> Result<Response, AppError> {
    use std::fmt::Write as _;
    let seller = super::media::seller_id(&s, &headers).await?;
    let date = format!("{month}-01");
    super::payouts::valid_date(&date)?;
    let mut tx = s.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let rows: Vec<ExportLine>=sqlx::query_as("SELECT e.order_id::text,e.period::text,e.rate,
        coalesce(e.buyer_inn,'') AS inn,btrim(coalesce(p.buyer_name,'')) AS buyer_name,e.operation,
        coalesce(to_char(e.movement_at AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD HH24:MI:SS'),'') AS stamp,
        e.amount,e.status,p.line_total_kopecks-p.refunded AS basis,v.fee_after_refund AS fee,
        coalesce(x.acquiring_fee,(SELECT l.acquiring FROM cp_lines l WHERE l.sale=e.order_id AND l.gross=p.line_total_kopecks)) AS acquiring_fee,v.remaining AS author_net,coalesce(t.sent,0) AS sent
        FROM npd_tax_events e JOIN npd_tax_positions p ON p.item_id=e.item_id
        LEFT JOIN payout_reportable_sales v ON v.item_id=p.item_id LEFT JOIN npd_settlement_items x ON x.order_id=e.order_id
        LEFT JOIN payout_item_totals t ON t.item_id=p.item_id
        WHERE e.seller_id=$1 AND e.period=$2::text::date
        ORDER BY e.order_id,e.operation NOT LIKE 'sale%',e.movement_at NULLS LAST,e.operation")
        .bind(seller).bind(&date).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut csv = String::from(
        "\u{feff}Заказ,Налоговый месяц,Ставка,ИНН покупателя,Наименование покупателя,Операция,Дата МСК,Сумма ₽,Статус ФНС,База после возвратов,Комиссия площадки,Комиссия эквайера,Начислено автору,Выплачено автору\r\n",
    );
    for r in rows {
        let money = super::cloud_checkout::decimal;
        let _ = write!(
            csv,
            "{},{},{},{},{},{},{},{},{}",
            csv_safe_cell(&r.order_id),
            csv_safe_cell(&r.period),
            r.rate,
            csv_safe_cell(&r.inn),
            csv_safe_cell(&r.buyer_name),
            csv_safe_cell(&r.operation),
            csv_safe_cell(&r.stamp),
            money(r.amount),
            csv_safe_cell(&r.status)
        );
        if r.operation == "sale" || r.operation.starts_with("sale:") {
            let optional = |v: Option<i64>| v.map(|n| money(n).to_string()).unwrap_or_default();
            let _ = write!(
                csv,
                ",{},{},{},{},{}",
                money(r.basis),
                optional(r.fee),
                optional(r.acquiring_fee),
                optional(r.author_net),
                money(r.sent)
            );
        } else {
            csv.push_str(",,,,,");
        }
        csv.push_str("\r\n");
    }
    Ok(super::visitor::no_store((
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=npd-register.csv",
            ),
        ],
        csv,
    )))
}

async fn offsets(s:&AppState,seller:Option<Uuid>)->Result<Vec<(String,String,i64,String)>,AppError>{
    Ok(sqlx::query_as("SELECT label,stamp,amount,status FROM (SELECT e.reference::text AS label,
        coalesce(to_char(greatest(e.event_at,o.paid_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),'Нет даты') AS stamp,e.amount,
        CASE WHEN EXISTS(SELECT FROM agency_fee_events f WHERE f.original=j.id) THEN 'Возврат комиссии отдельной строкой'
          WHEN EXISTS(SELECT FROM marketplace_refund_operations r WHERE r.order_id=e.reference)
          THEN 'Возврат · нужна сверка'
          WHEN j.id IS NULL THEN 'Нужна сверка основания'
          WHEN j.emailed IS NOT NULL THEN 'Чек отправлен'
          WHEN j.ofd_at IS NOT NULL AND j.delivery='ofd' THEN 'Передан ОФД'
          WHEN j.ofd_at IS NOT NULL AND j.email_reserved < now()-interval '5 minutes' THEN 'Проверить отправку'
          WHEN j.ofd_at IS NOT NULL THEN 'Ожидает отправки'
          WHEN j.proof IS NOT NULL THEN 'Ожидает ОФД'
          WHEN j.created_at<=now()-interval '10 minutes' THEN 'Нужна сверка кассы'
          WHEN j.claimed_at IS NOT NULL THEN 'На кассе'
          ELSE 'В очереди' END AS status, o.paid_at AS posted
        FROM npd_settlement_events e JOIN orders o ON o.id=e.reference
        LEFT JOIN mspos_jobs j ON j.fee_order=e.reference AND j.fee_contract=e.agreement_id
        WHERE e.event='fee' AND ($1::uuid IS NULL OR e.seller_id=$1)
        UNION ALL
        SELECT coalesce(f.deal_id,parent.fee_order)::text,
          to_char(f.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
          CASE WHEN f.reversal IS NULL THEN f.amount ELSE -f.amount END,
          CASE WHEN j.emailed IS NOT NULL THEN 'Чек отправлен'
          WHEN j.ofd_at IS NOT NULL AND j.delivery='ofd' THEN 'Передан ОФД'
          WHEN j.ofd_at IS NOT NULL AND j.email_reserved < now()-interval '5 minutes' THEN 'Проверить отправку'
          WHEN j.ofd_at IS NOT NULL THEN 'Ожидает отправки'
          WHEN j.proof IS NOT NULL THEN 'Ожидает ОФД'
          WHEN j.created_at<=now()-interval '10 minutes' THEN 'Нужна сверка кассы'
          WHEN j.claimed_at IS NOT NULL THEN 'На кассе'
          ELSE 'В очереди' END, f.created_at
        FROM agency_fee_events f JOIN seller_agreements a ON a.id=f.agreement_id
        JOIN mspos_jobs j ON j.agency_event=f.id LEFT JOIN mspos_jobs parent ON parent.id=f.original
        WHERE $1::uuid IS NULL OR a.user_id=$1) events ORDER BY posted DESC LIMIT 100").bind(seller).fetch_all(&s.db).await?)
}

#[cfg(test)]
mod csv_tests {
    use super::csv_safe_cell;

    #[test]
    fn csv_safe_cell_neutralizes_spreadsheet_formulas_and_quotes() {
        assert_eq!(
            csv_safe_cell("=HYPERLINK(\"http://evil\",\"x\")"),
            "\"'=HYPERLINK(\"\"http://evil\"\",\"\"x\"\")\""
        );
        assert_eq!(csv_safe_cell("+1+1"), "\"'+1+1\"");
        assert_eq!(csv_safe_cell("-2+3"), "\"'-2+3\"");
        assert_eq!(csv_safe_cell("@SUM(A1)"), "\"'@SUM(A1)\"");
        assert_eq!(csv_safe_cell("ООО \"Ромашка\", 1"), "\"ООО \"\"Ромашка\"\", 1\"");
        assert_eq!(csv_safe_cell("\u{00A0}=1+1"), "\"\'\u{00A0}=1+1\"");
        assert_eq!(csv_safe_cell("ИП Иванов"), "ИП Иванов");
    }
}
