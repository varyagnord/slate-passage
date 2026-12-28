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
    let alerts = sqlx::query_scalar("SELECT d.deal_number FROM exchange_agent_alerts a JOIN exchange_deals d ON d.id=a.deal_id ORDER BY d.updated_at DESC LIMIT 100").fetch_all(&s.db).await?;
    let rows=sqlx::query_as::<_,(String,String,String,i64,String,String,String,i64,i64,i64)>(
 "SELECT d.id::text,d.deal_number,d.title,d.gross_kopecks,d.payment_hold_status,coalesce(i.buyer_inn,''),coalesce(q.state,''),
 coalesce(q.executor_net,0),coalesce(q.platform_fee,0),coalesce(q.buyer_refund,0)
 FROM exchange_deals d LEFT JOIN exchange_agent_invoices i ON i.deal_id=d.id
 LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
 WHERE d.settlement_channel='agent_transfer' ORDER BY d.updated_at DESC LIMIT 100").fetch_all(&s.db).await?;
    let rows_ids: Vec<Uuid> = rows.iter().filter_map(|row| row.0.parse().ok()).collect();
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
 JOIN payout_bank_postings m ON m.document IN (i.deal_id,i.payment_ref) AND m.bank=i.bank AND m.source_digest=i.account_digest
 JOIN payout_bank_statements b ON b.id=m.statement_id WHERE d.status='awaiting_funding'
 AND m.counterparty_inn=i.buyer_inn AND m.amount=i.amount AND m.beneficiary='' AND m.direction='credit'
 AND m.reverses IS NULL AND (m.booked_at>=i.issued_at OR (m.bank='tochka' AND b.bank_api AND m.document=i.payment_ref AND m.booked_at=date_trunc('day',i.issued_at,'Europe/Moscow'))) ORDER BY m.booked_at DESC LIMIT 200").fetch_all(&s.db).await?;
    let mut banks = Vec::new();
    for (bank, label) in [
        ("tbank", "Т-Банк"),
        ("tochka", "Точка"),
        ("sber", "Сбер"),
        ("kontur", "Контур.Банк"),
    ] {
        let prefix = format!("PAYOUT_{}_STATEMENT", bank.to_uppercase());
        let configured =
            crate::services::signature_crypto::secret_file(&format!("{prefix}_TOKEN_FILE"))
                .is_some()
                && std::env::var(format!("{prefix}_ACCOUNTS"))
                    .unwrap_or_default()
                    .split(',')
                    .any(|pair| {
                        pair.trim()
                            .split_once(':')
                            .is_some_and(|(b, n)| account_digest(b, n).is_ok())
                    });
        let last:Option<String>=sqlx::query_scalar("SELECT to_char(max(as_of) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM payout_bank_statements WHERE bank=$1 AND bank_api").bind(bank).fetch_one(&s.db).await?;
        banks.push((
            label,
            configured,
            crate::services::payout_bank::BankClient::configured(bank),
            last.unwrap_or_default(),
        ));
    }
    let fixed = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT deal_id::text,bank,bik,account FROM agent_bill_accounts WHERE deal_id=ANY($1)",
    )
    .bind(&rows_ids)
    .fetch_all(&s.db)
    .await?;
    let legs=sqlx::query_as::<_,(String,String,String,i64,bool,String,String)>("SELECT l.deal_id::text,l.kind,l.id::text,l.amount,x.posting_id IS NOT NULL,CASE WHEN b.leg_id IS NULL THEN '' WHEN b.bank_reference IS NULL THEN 'unknown' ELSE 'created' END,i.bank FROM exchange_agent_legs l JOIN exchange_agent_invoices i USING(deal_id) LEFT JOIN exchange_agent_drafts b ON b.leg_id=l.id LEFT JOIN exchange_agent_debits x ON x.leg_id=l.id WHERE l.deal_id=ANY($1)")
      .bind(rows_ids).fetch_all(&s.db).await?.into_iter().map(|(d,k,id,a,done,state,tbank)|(d,k,id,Kopecks(a),done,state,super::payout_treasury::pilot() && crate::services::payout_bank::BankClient::configured(&tbank))).collect();
    Ok(visitor::no_store(HtmlTemplate(AgentTransfers {
        lang,
        deals,
        candidates,
        alerts,
        banks,
        legs,
        fixed,
    })))
}

#[derive(Deserialize)]
pub struct Action {
    deal: Uuid,
    verified: String,
    posting: Option<Uuid>,
    prepare: Option<String>,
    draft: Option<Uuid>,
    name: Option<String>,
    kpp: Option<String>,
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
    if let Some(leg) = f.draft {
        use crate::services::payout_bank::{BankClient, Draft};
        if !super::payout_treasury::pilot() {
            return Err(bad());
        }
        let recipient = f.account.ok_or_else(bad)?;
        let recipient_bik = f.bik.ok_or_else(bad)?;
        let digest = account_digest(&recipient_bik, &recipient)?;
        let (bank,source,bik,inn,amount,kind,date,legal,kpp):(String,String,String,String,i64,String,String,String,String)=
        sqlx::query_as("SELECT i.bank,i.account,i.bik,l.inn,l.amount,l.kind,(now() AT TIME ZONE 'Europe/Moscow')::date::text,p.legal_name,coalesce(p.kpp,'')
          FROM exchange_agent_legs l JOIN exchange_agent_invoices i USING(deal_id)
          JOIN exchange_settlement_queue q USING(deal_id) JOIN exchange_deals d ON d.id=l.deal_id
          JOIN seller_profiles p ON p.user_id=d.executor_id
          JOIN exchange_agent_matches a ON a.deal_id=d.id JOIN payout_bank_postings m ON m.id=a.posting_id
          WHERE l.id=$1 AND l.deal_id=$2 AND l.recipient_digest=$3 AND q.state='submitted' AND d.status='completed' AND NOT EXISTS(SELECT FROM exchange_agent_alerts WHERE deal_id=d.id)
          AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=i.bank AND x.source_digest=i.account_digest AND (x.document=l.id OR x.reverses=m.operation))
          AND NOT EXISTS(SELECT FROM exchange_agent_drafts WHERE leg_id=l.id)
          AND (l.kind='refund' OR (commerce_allowed(p.user_id,0) AND p.verified_at IS NOT NULL AND p.payout_state='ready'
             AND p.inn=l.inn AND l.recipient_version=(SELECT id FROM payout_recipient_versions WHERE seller_id=p.user_id ORDER BY id DESC LIMIT 1)))
          FOR UPDATE OF q,p")
          .bind(leg).bind(f.deal).bind(digest).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
        let (name, kpp) = if kind == "refund" {
            (f.name.unwrap_or_default(), f.kpp.unwrap_or_default())
        } else {
            (legal, kpp)
        };
        if name.trim().is_empty()
            || name.len() > 320
            || name.chars().any(char::is_control)
            || (inn.len() == 10 && (kpp.len() != 9 || !kpp.bytes().all(|c| c.is_ascii_digit())))
            || (inn.len() == 12 && !kpp.is_empty())
            || source == recipient && bik == recipient_bik
        {
            return Err(bad());
        }
        let client = BankClient::new(&bank).await.map_err(|_| bad())?;
        let number=sqlx::query_scalar("INSERT INTO exchange_agent_drafts(leg_id,actor) VALUES($1,$2) ON CONFLICT DO NOTHING RETURNING document_no")
            .bind(leg).bind(admin.user_id).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
        let mut body = Draft {
            bank: &bank,
            id: leg,
            number,
            date: &date,
            amount,
            source: &source,
            source_bik: &bik,
            recipient: &recipient,
            recipient_bik: &recipient_bik,
            name: name.trim(),
            inn: &inn,
            kpp: &kpp,
        }
        .body()
        .map_err(|_| bad())?;
        let note = if kind == "refund" {
            "Возврат по договору"
        } else {
            "Выплата по отчёту агента"
        };
        let path = if bank == "tochka" {
            "/Data/paymentPurpose"
        } else {
            "/paymentPurpose"
        };
        *body.pointer_mut(path).ok_or_else(bad)? = format!("{note}. MO-OUT-{leg}").into();
        tx.commit().await?;
        if let Ok(reference) = client.draft(leg, &body).await {
            sqlx::query("UPDATE exchange_agent_drafts SET bank_reference=$2 WHERE leg_id=$1 AND bank_reference IS NULL")
                .bind(leg).bind(reference).execute(&s.db).await?;
        }
        return Ok(Redirect::to("/admin/exchange/transfers"));
    }
    if f.prepare.as_deref() == Some("yes") {
        if admin.user_id != admin_access::OWNER
            || !sqlx::query_scalar::<_, bool>("SELECT prepare_agent_legs($1,$2)")
                .bind(f.deal)
                .bind(admin.user_id)
                .fetch_one(&mut *tx)
                .await?
        {
            return Err(bad());
        }
        tx.commit().await?;
        return Ok(Redirect::to("/admin/exchange/transfers"));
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
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM agent_bill_accounts WHERE deal_id=$1 AND (bank,bik,account)<>($2,$3,$4))").bind(f.deal).bind(&bank).bind(&bik).bind(&account).fetch_one(&mut *tx).await? {return Err(bad());}
        if !account.starts_with("40702810")
            || !matches!(bank.as_str(), "tochka" | "tbank" | "sber" | "kontur")
            || crate::services::commission::validate_inn_checksum(&inn).is_err()
        {
            return Err(bad());
        }
        let agreement = f.agreement.ok_or_else(bad)?;
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_profiles WHERE user_id=$1 AND tax_regime='npd')").bind(seller).fetch_one(&mut *tx).await? {
            let settings=crate::services::exchange::lock_intake(&mut tx).await?;
            let (contract,_)=super::exchange_cards::supplier(&mut tx,&settings,seller).await?;
            if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_agreements a CROSS JOIN mspos_control m WHERE a.id=$1 AND a.agreement_number=$2 AND m.mode='mspos' AND m.sale_fee_sdk AND m.alive_until>now())").bind(contract).bind(&agreement).fetch_one(&mut *tx).await? {return Err(bad())}
        }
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
