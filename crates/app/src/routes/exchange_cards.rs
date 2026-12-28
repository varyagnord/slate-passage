//! Agency service pilot. No escrow, no saved cards and no browser-side settlement.
use super::{
    auth::{AdminSession, require_same_origin},
    cloud_refunds::provider_call,
    customer, mspos, sales,
};
use crate::{
    error::AppError,
    services::{
        exchange::{self, ExchangeSettingsRow},
        subscription_billing as billing,
    },
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::Redirect,
};
use serde_json::{Value, json};
use uuid::Uuid;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
const CARD: &str = "b2c_cloudpayments";
fn unavailable() -> AppError {
    AppError::BadRequest(
        "Расчёт недоступен. Проверьте договор исполнителя, способ оплаты и готовность кассы."
            .into(),
    )
}
pub(crate) fn configured(s: &AppState) -> bool {
    billing::acquiring_ready(s)
        && s.config.cloudpayments_mode == "live"
        && std::env::var("EXCHANGE_SERVICE_TERMINAL").as_deref()
            == Ok(s.config.cloudpayments_public_id.as_str())
        && std::env::var("MSPOS_ONLY_TERMINAL").as_deref()
            == Ok(s.config.cloudpayments_public_id.as_str())
}
pub(crate) fn offered(s: &AppState, p: &ExchangeSettingsRow) -> bool {
    p.card_enabled && configured(s)
}
pub(crate) fn check_route(
    s: &AppState,
    p: &ExchangeSettingsRow,
    mode: &str,
    amount: i64,
) -> Result<(), AppError> {
    match mode {
        "agent_transfer" if p.invoice_enabled => Ok(()),
        CARD if offered(s, p) && (50000..=i64::from(p.card_limit_rub) * 100).contains(&amount) => {
            Ok(())
        }
        _ => Err(unavailable()),
    }
}
pub(super) async fn register_mandate(
    tx: &mut Tx<'_>,
    number: &str,
    reference: &str,
    actor: Uuid,
) -> Result<(), AppError> {
    if !(3..=100).contains(&reference.chars().count()) {
        return Err(unavailable());
    }
    let (id,seller):(Uuid,Uuid)=sqlx::query_as("SELECT id,user_id FROM seller_agreements WHERE agreement_number=$1 AND kind IN ('joining_statement','offer_addendum') AND signed_at<=now() AND user_id<>$2").bind(number).bind(actor).fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    super::cloud_checkout::local_supplier(&mut **tx, seller)
        .await?
        .ok_or_else(unavailable)?;
    sqlx::query("INSERT INTO exchange_mandates(agreement_id,reference,reviewer) VALUES($1,$2,$3) ON CONFLICT DO NOTHING").bind(id).bind(reference).bind(actor).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO exchange_authorizations(seller,agreement_id,reference,reviewer) VALUES($1,$2,$3,$4)
    ON CONFLICT(seller) DO UPDATE SET agreement_id=excluded.agreement_id,reference=excluded.reference,reviewer=excluded.reviewer,enabled=true,changed_at=clock_timestamp()")
    .bind(seller).bind(id).bind(reference).bind(actor).execute(&mut **tx).await?;
    Ok(())
}
pub(super) async fn revoke(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let mut tx = super::admin_access::management(&s, actor).await?;
    sqlx::query("UPDATE exchange_authorizations SET enabled=false, reviewer=$2,changed_at=clock_timestamp() WHERE seller=$1 AND enabled").bind(id).bind(actor.user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/exchange#mandates"))
}
pub(crate) async fn supplier(
    tx: &mut Tx<'_>,
    p: &ExchangeSettingsRow,
    seller: Uuid,
) -> Result<(Uuid, String), AppError> {
    let id=sqlx::query_as("SELECT a.id,x.reference FROM exchange_authorizations x JOIN seller_agreements a ON a.id=x.agreement_id AND a.user_id=x.seller
 JOIN seller_profiles p ON p.user_id=a.user_id AND a.inn=p.inn AND a.legal_type=p.legal_type
 JOIN users u ON u.id=p.user_id AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
 JOIN legal_documents l ON l.id=a.legal_doc_id AND l.doc_type='seller_agency_offer' AND l.is_active AND l.effective_from<=now()
 WHERE x.seller=$1 AND x.enabled AND a.kind IN ('joining_statement','offer_addendum') AND a.signed_at<=now()
 AND ((p.legal_type IN ('ip','ooo') AND p.tax_regime='usn_no_vat') OR
 ($2 AND p.tax_regime='npd' AND p.legal_type IN ('ip','self_employed_npd') AND p.npd_own_work_confirmed_at IS NOT NULL
 AND u.email_verified_at IS NOT NULL AND length(u.email::text)<=64 AND u.email::text ~ '^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}$'))
 AND commerce_allowed(p.user_id,0) FOR SHARE OF p,x")
 .bind(seller).bind(p.npd_enabled).fetch_optional(&mut **tx).await?.ok_or_else(||AppError::BadRequest("До выбора исполнителя нужно подтвердить его профиль и поручение на приём платежей за работы.".into()))?;
    super::cloud_checkout::local_supplier(&mut **tx, seller)
        .await?
        .ok_or_else(unavailable)?;
    Ok(id)
}
async fn ready(s: &AppState, tx: &mut Tx<'_>, seller: Uuid) -> Result<(), AppError> {
    let policy = sales::load(s, &mut **tx, true).await?;
    let category: String =
        sqlx::query_scalar("SELECT CASE WHEN tax_regime='npd' THEN 'npd' ELSE legal_type END FROM seller_profiles WHERE user_id=$1")
            .bind(seller)
            .fetch_one(&mut **tx)
            .await?;
    if !policy.permits(false, false, false)
        || !policy.seller_enabled(Some(&category))
        || !sqlx::query_scalar::<_, bool>(
            "SELECT cards FROM acquiring_routes WHERE provider='cloudpayments' FOR SHARE",
        )
        .fetch_one(&mut **tx)
        .await?
        || mspos::mode(tx, s).await? != "mspos"
        || !sales::agent_device(&mut **tx).await?
        || !sales::reconciliation(&mut **tx).await?
        || !sqlx::query_scalar::<_, bool>(
            "SELECT exchange_sdk AND subscription_sdk AND ofd_queue=0 AND (NOT $1 OR (sale_fee_sdk AND fee_return_sdk)) FROM mspos_control",
        ).bind(category=="npd")
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(unavailable());
    }
    Ok(())
}
pub(crate) async fn reserve(
    s: &AppState,
    tx: &mut Tx<'_>,
    p: &ExchangeSettingsRow,
    id: Uuid,
    buyer: Uuid,
    seller: Uuid,
    k: i64,
    title: &str,
) -> Result<(), AppError> {
    let (agreement, mandate) = supplier(tx, p, seller).await?;
    ready(s, tx, seller).await?;
    let email:String=sqlx::query_scalar("SELECT email::text FROM users WHERE id=$1 AND email_verified_at IS NOT NULL AND email IS NOT NULL AND email::text ~ '^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}$' ")
 .bind(buyer).fetch_optional(&mut **tx).await?.ok_or_else(||AppError::BadRequest("Подтвердите адрес электронной почты для чека.".into()))?;
    let lines = json!([{"label":title,"amount_kopecks":k,"method":1,"object":4}]);
    let body = billing::build_customer_receipt(
        tx, seller, title, "service", k, k, &email, &lines, "mspos", false,
    )
    .await
    .map_err(|_| unavailable())?;
    sqlx::query("INSERT INTO exchange_card_orders(deal_id,agreement_id,terminal,amount,receipt,mandate) VALUES($1,$2,$3,$4,$5,$6)")
 .bind(id).bind(agreement).bind(&s.config.cloudpayments_public_id).bind(k).bind(&body["cloudpayments"]["customerReceipt"]).bind(mandate).execute(&mut **tx).await?;
    Ok(())
}
async fn recheck(s: &AppState, tx: &mut Tx<'_>, id: Uuid) -> Result<(), AppError> {
    let p = exchange::lock_intake(tx).await?;
    let (seller,k,agreement,old,mandate):(Uuid,i64,Uuid,Value,String)=sqlx::query_as("SELECT d.executor_id,c.amount,c.agreement_id,c.receipt,c.mandate FROM exchange_card_orders c JOIN exchange_deals d ON d.id=c.deal_id
 WHERE c.deal_id=$1 AND c.reviewed_by IS NOT NULL AND d.status='awaiting_funding' AND c.paid_tx IS NULL AND d.gross_kopecks=c.amount AND c.terminal=$2")
 .bind(id).bind(&s.config.cloudpayments_public_id).fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    check_route(s, &p, CARD, k)?;
    if supplier(tx, &p, seller).await? != (agreement, mandate) {
        return Err(unavailable());
    }
    ready(s, tx, seller).await?;
    let (name, inn, phone) = super::cloud_checkout::local_supplier(&mut **tx, seller)
        .await?
        .ok_or_else(unavailable)?;
    if old["Items"][0]["PurveyorData"] != json!({"Name":name,"Inn":inn,"Phone":phone}) {
        return Err(unavailable());
    }
    Ok(())
}
fn creds(s: &AppState) -> (String, String) {
    (
        s.config.cloudpayments_public_id.clone(),
        s.config.cloudpayments_api_secret.clone(),
    )
}
pub async fn pay(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let user = customer::current(&s, &h)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let mut tx = s.db.begin().await?;
    let (amount,title,url,requested):(i64,String,Option<String>,bool)=sqlx::query_as("SELECT c.amount,c.receipt#>>'{Items,0,label}',c.pay_url,c.requested_at IS NOT NULL FROM exchange_card_orders c JOIN exchange_deals d ON d.id=c.deal_id WHERE d.buyer_id=$1 AND d.id=$2 AND c.checked_tx IS NULL FOR UPDATE OF c")
 .bind(user.id).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    recheck(&s, &mut tx, id).await?;
    if let Some(url) = url.filter(|v| billing::valid_payment_url(v)) {
        tx.commit().await?;
        return Ok(Redirect::to(&url));
    }
    if requested {
        return Err(AppError::BadRequest(
            "Ссылка уже запрошена. Дождитесь сверки с банком.".into(),
        ));
    }
    sqlx::query("UPDATE exchange_card_orders SET requested_at=now() WHERE deal_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let back = format!(
        "{}/exchange/deals/{id}",
        s.config.primary_origin.as_str().trim_end_matches('/')
    );
    let result=provider_call(&s,&creds(&s),"orders/create",json!({"Amount":billing::kopecks_decimal(amount),"Currency":"RUB","AccountId":user.id,
 "Description":title,"RequireConfirmation":false,"SendEmail":false,"InvoiceId":id,"SuccessRedirectUrl":back,"FailRedirectUrl":back}),Some(id)).await.ok_or_else(unavailable)?;
    let url = result["Model"]["Url"]
        .as_str()
        .filter(|v| result["Success"] == true && billing::valid_payment_url(v))
        .ok_or_else(unavailable)?;
    let n=sqlx::query("UPDATE exchange_card_orders SET pay_url=$2 WHERE deal_id=$1 AND pay_url IS NULL AND checked_tx IS NULL").bind(id).bind(url).execute(&s.db).await?;
    if n.rows_affected() != 1 {
        return Err(unavailable());
    }
    Ok(Redirect::to(url))
}
pub(super) async fn refund(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let mut tx = super::admin_access::management(&s, actor).await?;
    if !configured(&s) || mspos::mode(&mut tx, &s).await? != "mspos" {
        return Err(unavailable());
    }
    let (txn,k,request):(String,i64,Uuid)=sqlx::query_as("UPDATE exchange_card_orders c SET refund_request=uuidv7(),refund_actor=$3 FROM exchange_settlement_queue q
 WHERE c.deal_id=$1 AND c.terminal=$2 AND q.deal_id=c.deal_id AND c.paid_tx IS NOT NULL AND c.refund_request IS NULL AND c.refunded_tx IS NULL
 AND q.buyer_refund BETWEEN 1 AND c.amount AND q.state='pending_review' AND EXISTS(SELECT FROM exchange_card_receipts r JOIN mspos_jobs j ON j.exchange_receipt=r.id WHERE r.deal_id=c.deal_id AND r.phase='prepay' AND j.ofd_at IS NOT NULL)
 RETURNING c.paid_tx,q.buyer_refund,c.refund_request").bind(id).bind(&s.config.cloudpayments_public_id).bind(actor.user_id).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    let number = txn.parse::<u64>().map_err(|_| unavailable())?;
    tx.commit().await?;
    // A timeout is ambiguous. Never retry a money movement from a browser refresh.
    let response = provider_call(
        &s,
        &creds(&s),
        "payments/refund",
        json!({"TransactionId":number,"Amount":billing::kopecks_decimal(k)}),
        Some(request),
    )
    .await;
    if !response.is_some_and(|v| v["Success"] == true) {
        return Err(AppError::BadRequest(
            "Нужна сверка возврата с CloudPayments. Повторная отправка заблокирована.".into(),
        ));
    }
    Ok(Redirect::to("/admin/exchange#cards"))
}
pub(super) async fn report(
    s: &AppState,
) -> Result<
    Vec<(
        String,
        String,
        String,
        String,
        i64,
        i64,
        bool,
        bool,
        i64,
        i64,
        String,
        String,
    )>,
    AppError,
> {
    Ok(sqlx::query_as("SELECT c.deal_id::text,d.deal_number,concat(d.title,' · ',c.mandate,' · ',c.receipt#>>'{Items,0,PurveyorData,Name}',' · ИНН ',c.receipt#>>'{Items,0,PurveyorData,Inn}',' · ',coalesce(c.paid_tx,'')),CASE WHEN EXISTS(SELECT FROM exchange_agent_alerts aa WHERE aa.deal_id=d.id) THEN 'Конфликт выписки' WHEN q.state='confirmed' THEN 'Расчёт подтверждён' WHEN c.reviewed_by IS NULL THEN 'Проверить предмет договора' WHEN c.refunded_tx IS NOT NULL THEN 'Возврат подтверждён' WHEN c.refund_request IS NOT NULL THEN 'Сверить возврат'
 WHEN c.paid_tx IS NOT NULL THEN 'Оплата подтверждена' WHEN c.checked_tx IS NOT NULL THEN 'Проверить платёж' WHEN c.pay_url IS NOT NULL THEN 'Ссылка создана' WHEN c.requested_at IS NOT NULL THEN 'Сверить ссылку' ELSE 'Ожидает оплаты' END,
 c.amount,coalesce(q.buyer_refund,0),c.refund_request IS NULL AND coalesce(q.buyer_refund,0)>0 AND EXISTS(SELECT FROM exchange_card_receipts rr JOIN mspos_jobs j ON j.exchange_receipt=rr.id WHERE rr.deal_id=d.id AND rr.phase='prepay' AND j.ofd_at IS NOT NULL),c.reviewed_by IS NULL,
 coalesce(q.executor_net,0),coalesce(q.platform_fee,0),
 CASE WHEN q.buyer_refund>0 AND c.refunded_tx IS NULL THEN 'refund'
 WHEN EXISTS(SELECT FROM exchange_card_receipts rr JOIN mspos_jobs j ON j.exchange_receipt=rr.id WHERE rr.deal_id=d.id AND j.ofd_at IS NULL)
 OR EXISTS(SELECT FROM agency_fee_events e JOIN mspos_jobs j ON j.agency_event=e.id WHERE e.deal_id=d.id AND j.ofd_at IS NULL) THEN 'ofd'
 ELSE coalesce(q.state,'') END,
 coalesce((SELECT l.id::text FROM exchange_agent_legs l WHERE l.deal_id=d.id AND l.kind='author'),'')
 FROM exchange_card_orders c JOIN exchange_deals d ON d.id=c.deal_id LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id ORDER BY (q.state='confirmed') ASC NULLS FIRST,c.created_at DESC LIMIT 100").fetch_all(&s.db).await?)
}

#[derive(sqlx::FromRow)]
struct Card {
    id: Uuid,
    buyer: Uuid,
    amount: i64,
    checked: Option<String>,
    paid: Option<String>,
    returned: Option<String>,
    refund: Option<i64>,
    has_link: bool,
}
// Called only after signature verification, using the original request bytes.
pub(super) async fn notification(
    s: &AppState,
    tx: &mut Tx<'_>,
    event: &str,
    n: &super::cloud_checkout::Notification,
) -> Result<Option<u8>, AppError> {
    let Some(c)=sqlx::query_as::<_,Card>("SELECT c.deal_id AS id,d.buyer_id AS buyer,c.amount,c.checked_tx AS checked,c.paid_tx AS paid,c.refunded_tx AS returned,
 CASE WHEN c.refund_request IS NOT NULL THEN q.buyer_refund END AS refund,c.pay_url IS NOT NULL AS has_link
 FROM exchange_card_orders c JOIN exchange_deals d ON d.id=c.deal_id LEFT JOIN exchange_settlement_queue q ON q.deal_id=c.deal_id
 WHERE (c.deal_id=$1 OR ($1 IS NULL AND c.paid_tx=$2)) AND c.terminal=$3 FOR UPDATE OF c")
 .bind(n.invoice_id).bind(&n.payment_transaction_id).bind(&s.config.cloudpayments_public_id).fetch_optional(&mut **tx).await? else{return Ok(None)};
    let refused = Some(13);
    let ok = Some(0);
    let Some(k) = super::seller_products::amount(&n.amount).filter(|v| *v > 0) else {
        return Ok(refused);
    };
    let key = n.transaction_id.as_str();
    if !super::cloud_checkout::transaction_id(key)
        || key.parse::<u64>().unwrap_or_default() == 0
        || n.account_id.is_some_and(|id| id != c.buyer)
    {
        return Ok(refused);
    }
    if event == "refund" {
        if n.operation_type.as_deref() != Some("Refund")
            || c.paid.is_none()
            || c.paid != n.payment_transaction_id
            || c.refund != Some(k)
            || n.currency
                .as_deref()
                .is_some_and(|v| !v.is_empty() && v != "RUB")
            || n.test_mode
                .as_deref()
                .is_some_and(|v| !v.is_empty() && v != "0")
        {
            return Ok(refused);
        }
        if let Some(done) = c.returned {
            return Ok(if done == key { ok } else { refused });
        }
        sqlx::query("UPDATE exchange_card_orders SET refunded_tx=$2,refunded_at=clock_timestamp() WHERE deal_id=$1").bind(c.id).bind(key).execute(&mut **tx).await?;
        sqlx::query("SELECT exchange_card_receipt($1,'refund',$2)")
            .bind(c.id)
            .bind(k)
            .execute(&mut **tx)
            .await?;
        return Ok(ok);
    }
    if n.invoice_id != Some(c.id)
        || n.account_id != Some(c.buyer)
        || k != c.amount
        || n.currency.as_deref() != Some("RUB")
        || n.test_mode.as_deref() != Some("0")
        || n.operation_type.as_deref() != Some("Payment")
        || !c.has_link
    {
        return Ok(refused);
    }
    match event {
        "check" if c.paid.is_none() && c.checked.as_deref().is_none_or(|v| v == key) => {
            match recheck(s, tx, c.id).await {
                Ok(()) => {}
                Err(AppError::BadRequest(_)) => return Ok(refused),
                Err(e) => return Err(e),
            }
            sqlx::query("UPDATE exchange_card_orders SET checked_tx=$2 WHERE deal_id=$1")
                .bind(c.id)
                .bind(key)
                .execute(&mut **tx)
                .await?;
        }
        "pay" if n.status.as_deref() == Some("Completed") && c.checked.as_deref() == Some(key) => {
            if c.paid.is_some() {
                return Ok(ok);
            }
            sqlx::query("UPDATE exchange_card_orders SET paid_tx=$2, paid_at=clock_timestamp() WHERE deal_id=$1").bind(c.id).bind(key).execute(&mut **tx).await?;
            sqlx::query("INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency) VALUES($1,'b2c_cloudpayments_54fz',$2,$3,'RUB')").bind(c.id).bind(key).bind(k).execute(&mut **tx).await?;
        }
        "fail" => {
            sqlx::query("UPDATE exchange_card_orders SET checked_tx=NULL WHERE deal_id=$1 AND checked_tx=$2 AND paid_tx IS NULL").bind(c.id).bind(key).execute(&mut **tx).await?;
        }
        _ => return Ok(refused),
    }
    Ok(ok)
}

#[derive(serde::Deserialize)]
pub(super) struct Review {
    subject: i32,
    label: String,
    confirmed: Option<String>,
}
pub(super) async fn approve(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
    axum::Form(f): axum::Form<Review>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let mut tx = super::admin_access::management(&s, actor).await?;
    let label = f.label.trim();
    if !matches!(f.subject, 3 | 4)
        || f.confirmed.as_deref() != Some("yes")
        || !(3..=128).contains(&label.chars().count())
        || !label
            .chars()
            .all(|c| matches!(c,' '..='~'|'А'..='я'|'ё'|'Ё'|'№'|'«'|'»'|'–'|'—'))
    {
        return Err(AppError::BadRequest(
            "Проверьте предмет расчёта и название позиции в чеке.".into(),
        ));
    }
    let n=sqlx::query("UPDATE exchange_card_orders SET receipt=jsonb_set(receipt,'{Items,0}',receipt#>'{Items,0}'||jsonb_build_object('label',$2::text,'object',$3::int,'measurementUnit',CASE WHEN $3=4 THEN 'усл' ELSE 'шт' END)), reviewed_by=$4,reviewed_at=now()
 WHERE deal_id=$1 AND EXISTS(SELECT FROM exchange_deals WHERE id=$1 AND $4 NOT IN (buyer_id,executor_id)) AND reviewed_by IS NULL AND requested_at IS NULL AND paid_tx IS NULL").bind(id).bind(label).bind(f.subject).bind(actor.user_id).execute(&mut *tx).await?;
    if n.rows_affected() != 1 {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/exchange#cards"))
}
#[derive(serde::Deserialize)]
pub(super) struct Dispute {
    reason: String,
}
pub(super) async fn dispute(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
    axum::Form(f): axum::Form<Dispute>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let user = customer::current(&s, &h)
        .await?
        .ok_or(AppError::Unauthorized)?;
    if !(10..=1500).contains(&f.reason.trim().chars().count()) {
        return Err(AppError::BadRequest(
            "Опишите причину спора от 10 до 1500 символов.".into(),
        ));
    }
    let n=sqlx::query("WITH locked AS (UPDATE exchange_deals SET status='disputed',updated_at=now() WHERE id=$1 AND $2 IN (buyer_id,executor_id) AND status='in_progress' AND payment_hold_status IN ('agent_received','card_received') RETURNING id)
 INSERT INTO exchange_disputes(deal_id,opened_by,reason) SELECT id,$2,$3 FROM locked").bind(id).bind(user.id).bind(f.reason.trim()).execute(&s.db).await?;
    if n.rows_affected() != 1 {
        return Err(unavailable());
    }
    s.cache.bump_exchange();
    Ok(Redirect::to(&format!("/exchange/deals/{id}")))
}

pub async fn download(
    State(s): State<AppState>,
    Path((id, part)): Path<(Uuid, Uuid)>,
    h: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let u = customer::current(&s, &h)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT a.archive FROM exchange_deliverables a JOIN exchange_milestones m ON a.milestone_id=m.id JOIN exchange_deals d ON d.id=m.deal_id WHERE d.id=$1 AND m.id=$2 AND $3 IN(d.buyer_id,d.executor_id) AND m.ocmod_scan_status IN ('clean','warning')")
 .bind(id).bind(part).bind(u.id).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    Ok((
        [
            ("content-type", "application/zip"),
            ("cache-control", "private, no-store"),
            (
                "content-disposition",
                "attachment; filename=result.ocmod.zip",
            ),
            ("x-content-type-options", "nosniff"),
        ],
        bytes,
    ))
}
#[derive(serde::Deserialize)]
pub(super) struct Settlement {
    #[serde(default)]
    report: String,
    #[serde(default)]
    register: String,
}
pub(super) async fn settle(
    State(s): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
    axum::Form(f): axum::Form<Settlement>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &h)?;
    let mut tx = super::admin_access::management(&s, actor).await?;
    let (bank,bik,account):(String,String,String)=sqlx::query_as("SELECT bank,bik,account FROM agent_bill_accounts WHERE deal_id=$1 AND account IS NOT NULL AND bik IS NOT NULL").bind(id).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    let hash = super::payout_treasury::account_digest(&bik, &account)?;
    if !sqlx::query_scalar::<_, bool>("SELECT settle_card($1,$2,$3,$4,$5,$6)")
        .bind(id)
        .bind(actor.user_id)
        .bind(f.report.trim())
        .bind(f.register.trim())
        .bind(bank)
        .bind(hash)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(AppError::BadRequest(
            "Проверьте чеки ОФД, возврат, отчёт, реквизиты получателя и выписку банка.".into(),
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/exchange#cards"))
}
