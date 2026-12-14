use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
    payout_treasury::account_digest,
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::{Kopecks, exchange::AgentTransfers};
use serde::Deserialize;
use uuid::Uuid;

pub async fn editor(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    if admin.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let rows=sqlx::query_as::<_,(String,String,String,i64,String,String,String,i64,i64,i64)>(
 "SELECT d.id::text,d.deal_number,d.title,d.gross_kopecks,d.payment_hold_status,coalesce(i.buyer_inn,''),coalesce(q.state,''),
 coalesce(q.executor_net,0),coalesce(q.platform_fee,0),coalesce(q.buyer_refund,0)
 FROM exchange_deals d LEFT JOIN exchange_agent_invoices i ON i.deal_id=d.id
 LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
 WHERE d.settlement_channel='agent_transfer' ORDER BY d.updated_at DESC LIMIT 100").fetch_all(&s.db).await?;
    let deals = rows
        .into_iter()
        .map(
            |(id, n, title, gross, hold, inn, status, net, fee, refund)| {
                (
                    id,
                    n,
                    title,
                    Kopecks(gross),
                    hold,
                    inn,
                    status,
                    Kopecks(net),
                    Kopecks(fee),
                    Kopecks(refund),
                )
            },
        )
        .collect();
    let candidates=sqlx::query_as::<_,(String,String,String,String,bool)>(
 "SELECT i.deal_id::text,m.id::text,m.operation,to_char(m.booked_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),b.bank_api
 FROM exchange_agent_invoices i JOIN exchange_deals d ON d.id=i.deal_id
 JOIN payout_bank_postings m ON m.document=i.deal_id AND m.bank=i.bank AND m.source_digest=i.account_digest
 JOIN payout_bank_statements b ON b.id=m.statement_id WHERE d.status='awaiting_funding'
 AND m.counterparty_inn=i.buyer_inn AND m.amount=i.amount AND m.beneficiary='' AND m.direction='credit'
 AND m.reverses IS NULL AND m.booked_at>=i.issued_at ORDER BY m.booked_at DESC LIMIT 200").fetch_all(&s.db).await?;
    Ok(visitor::no_store(HtmlTemplate(AgentTransfers {
        lang,
        deals,
        candidates,
    })))
}

#[derive(Deserialize)]
pub struct Action {
    deal: Uuid,
    verified: String,
    posting: Option<Uuid>,
    bank: Option<String>,
    bik: Option<String>,
    account: Option<String>,
    agreement: Option<String>,
    buyer_inn: Option<String>,
}
pub async fn save(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Action>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, admin).await?;
    let bad = || {
        AppError::BadRequest(
            "Проверьте договор исполнителя, реквизиты, выписку и текущее состояние сделки.".into(),
        )
    };
    if f.verified != "yes" {
        return Err(bad());
    }
    let (seller,amount):(Uuid,i64)=sqlx::query_as("SELECT executor_id,gross_kopecks FROM exchange_deals WHERE id=$1 AND settlement_channel='agent_transfer' AND status='awaiting_funding' FOR UPDATE")
 .bind(f.deal).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
    if let Some(posting) = f.posting {
        sqlx::query(
            "INSERT INTO exchange_agent_matches(deal_id,posting_id,actor) VALUES($1,$2,$3)",
        )
        .bind(f.deal)
        .bind(posting)
        .bind(admin.user_id)
        .execute(&mut *tx)
        .await
        .map_err(
            |e| match e.as_database_error().and_then(|d| d.code()).as_deref() {
                Some("23514" | "23505" | "23503") => bad(),
                _ => AppError::Database(e),
            },
        )?;
    } else {
        let inn = f.buyer_inn.ok_or_else(bad)?;
        let bank = f.bank.ok_or_else(bad)?;
        let bik = f.bik.ok_or_else(bad)?;
        let account = f.account.ok_or_else(bad)?;
        let digest = account_digest(&bik, &account)?;
        if !account.starts_with("40702810")
            || !matches!(bank.as_str(), "tochka" | "tbank")
            || crate::services::commission::validate_inn_checksum(&inn).is_err()
        {
            return Err(bad());
        }
        let agreement = f.agreement.ok_or_else(bad)?;
        let n=sqlx::query("INSERT INTO exchange_agent_invoices(deal_id,agreement_id,actor,buyer_inn,bank,bik,account,account_digest,amount)
   SELECT $1,a.id,$2,$3,$4,$5,$6,$7,$8 FROM seller_agreements a JOIN seller_profiles p ON p.user_id=a.user_id AND p.inn=a.inn
   WHERE a.user_id=$9 AND a.agreement_number=$10 AND a.kind IN ('joining_statement','offer_addendum') AND p.inn<>$3
     AND commerce_allowed(a.user_id,0) FOR SHARE OF p ON CONFLICT DO NOTHING")
    .bind(f.deal).bind(admin.user_id).bind(inn).bind(&bank).bind(bik).bind(account).bind(digest).bind(amount).bind(seller).bind(agreement.trim())
    .execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(bad());
        }
        sqlx::query("UPDATE exchange_deals SET payment_hold_status='b2b_invoice_issued',updated_at=now() WHERE id=$1").bind(f.deal).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    s.cache.bump_exchange();
    Ok(Redirect::to("/admin/exchange/transfers"))
}
