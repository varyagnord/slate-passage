//! Single-sale manual banking pilot. Application reserves the sale and reconciles
//! the resulting statement. The bank operator signs any transfer in the bank.
use super::{
    auth::AdminSession,
    payouts::{bad, strong},
    visitor::no_store,
};
use crate::{
    error::AppError,
    services::{payouts::rubles, signature_crypto::sha256},
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Path, State},
    http::header,
    response::{Redirect, Response},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
const HOME: &str = "/admin/payouts#settlements";
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn reference(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 160 && !s.chars().any(char::is_control)
}
pub(super) fn account_digest(bik: &str, account: &str) -> Result<String, AppError> {
    if bik.len() != 9
        || account.len() != 20
        || !bik
            .bytes()
            .chain(account.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(bad("Проверьте длину БИК и номера счёта."));
    }
    let sum: u32 = bik
        .bytes()
        .skip(6)
        .chain(account.bytes())
        .zip([7, 1, 3].into_iter().cycle())
        .map(|(digit, weight)| u32::from(digit - b'0') * weight)
        .sum();
    if sum % 10 != 0 || account.bytes().all(|b| b == b'0') {
        return Err(bad("Контрольная сумма банковского счёта не совпала."));
    }
    Ok(sha256(
        format!("bank-account-v1/{bik}/{account}").as_bytes(),
    ))
}

fn nominal_pilot() -> bool {
    std::env::var("PAYOUT_NOMINAL_PILOT").as_deref() == Ok("1")
}
pub fn pilot() -> bool {
    std::env::var("PAYOUT_MANUAL_PILOT").as_deref() == Ok("1")
}
#[derive(Deserialize)]
pub struct Recipient {
    seller: Uuid,
    bik: String,
    account: String,
    document: String,
    inn: String,
}
pub async fn recipient(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Recipient>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    if !reference(&f.document) || a.user_id == f.seller {
        return Err(bad(
            "Укажите основание проверки реквизитов независимого получателя.",
        ));
    }
    let digest = account_digest(&f.bik, &f.account)?;
    let id=sqlx::query_scalar::<_,Uuid>("SELECT user_id FROM seller_profiles WHERE user_id=$1 AND verified_at IS NOT NULL AND inn=$2 AND legal_type IN ('ooo','ip','self_employed_npd') FOR UPDATE")
        .bind(f.seller).bind(&f.inn).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Нужен проверенный профиль автора с указанным ИНН."))?;
    let latest:Option<(String,String)>=sqlx::query_as("SELECT recipient_digest,document_ref FROM payout_recipient_versions WHERE seller_id=$1 AND inn=$2 ORDER BY id DESC LIMIT 1").bind(id).bind(&f.inn).fetch_optional(&mut *tx).await?;
    if !latest.is_some_and(|(d, r)| d == digest && r == f.document.trim()) {
        sqlx::query("INSERT INTO payout_recipient_versions(seller_id,recipient_digest,masked_account,document_ref,registered_by,inn) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(id).bind(digest).bind(&f.account[16..]).bind(f.document.trim()).bind(a.user_id).bind(&f.inn).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE seller_profiles SET payout_state='ready',updated_at=now() WHERE user_id=$1 AND payout_state='not_configured'").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Reserve {
    order: Uuid,

    request_id: Uuid,
}
pub async fn reserve(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Reserve>,
) -> Result<Redirect, AppError> {
    reserve_checked(&s,Some(a),f.request_id,f.order).await
}
pub(super) async fn reserve_checked(s:&AppState,admin:Option<AdminSession>,request_id:Uuid,order:Uuid)->Result<Redirect,AppError>{
    let f=Reserve{request_id,order};
    let mut tx=s.db.begin().await?;
    let automatic=admin.is_none();
    let actor=if let Some(a)=admin { strong(&mut tx,a).await?; a.user_id } else {
        if std::env::var("PAYOUT_AUTO_RESERVE").as_deref()!=Ok("1"){return Err(bad("Автоматический резерв выключен."));}
        super::admin_access::OWNER
    };
    if !pilot() {
        return Err(bad("Боевой пилот ещё не открыт."));
    }

    // Lock the same order used for refund posting. Serialize reservations per seller, too.
    sqlx::query("SELECT id FROM orders WHERE id=$1 FOR UPDATE")
        .bind(f.order)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let seller:Uuid=sqlx::query_scalar("SELECT sp.user_id FROM seller_profiles sp JOIN order_items i ON i.seller_id=sp.user_id WHERE i.order_id=$1 AND sp.user_id<>$2
        AND sp.verified_at IS NOT NULL AND sp.legal_type IN ('ooo','ip','self_employed_npd') AND sp.payout_state='ready' FOR UPDATE OF sp")
        .bind(f.order).bind(actor).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Проверьте статус выплат и реквизиты автора."))?;
    let intent = sqlx::query_as::<_,(Uuid,Uuid,i64,Uuid)>("SELECT id,anchor_id,amount,recipient_version FROM seller_pay_requests WHERE seller=$1 AND state IN ('queued','review') FOR UPDATE")
        .bind(seller).fetch_optional(&mut *tx).await?;
    if intent.is_some_and(|(id,order,_,_)| id!=f.request_id || order!=f.order) || (intent.is_none() && (automatic || sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_pay_requests WHERE id=$1 AND state<>'reserved')").bind(f.request_id).fetch_one(&mut *tx).await?)) {
        return Err(bad("Проверьте активную заявку в казначействе."));
    }
    if automatic && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_pay_requests WHERE id=$1 AND state='queued')").bind(f.request_id).fetch_one(&mut *tx).await? {return Err(bad("Заявка требует проверки."));}
    let limit=intent.map(|v|v.2);
    let version=intent.map(|v|v.3);
    if let Some(old) =
        sqlx::query_scalar::<_, Uuid>("SELECT order_id FROM payout_instructions WHERE id=$1")
            .bind(f.request_id)
            .fetch_optional(&mut *tx)
            .await?
    {
        return if old == f.order {
            Ok(Redirect::to(HOME))
        } else {
            Err(bad("Обновите форму."))
        };
    }
    if let Some(problem)=sqlx::query_scalar::<_,Option<String>>("SELECT payout_tax_problem($1)").bind(seller).fetch_one(&mut *tx).await? {
        sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target)
            VALUES('tax:'||$1::uuid::text||':'||(now() AT TIME ZONE 'Europe/Moscow')::date||':'||md5($2),$2,'/admin/payouts#npd') ON CONFLICT DO NOTHING")
            .bind(seller).bind(&problem).execute(&mut *tx).await?;
        tx.commit().await?;
        return Err(bad(&problem));
    }
    let blocked: bool = sqlx::query_scalar("SELECT payout_seller_blocked($1)")
        .bind(seller)
        .fetch_one(&mut *tx)
        .await?;
    if blocked {
        return Err(bad(
            "Сначала сверьте возвраты, долги и неподтверждённые начисления автора.",
        ));
    }
    let (bik,acct):(String,String)=sqlx::query_as("SELECT bik,account FROM payout_funding_groups WHERE order_id=$1")
        .bind(f.order).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Нет подтверждённых начислений по этому заказу."))?;
    let source = account_digest(&bik, &acct)?;
    lock_funds(&mut tx, &source).await?;
    // The chosen sale identifies the contract and source; allocate every positive,
    // mature line in that pool while holding the seller and account locks.
    let inserted=sqlx::query("WITH anchor AS (SELECT item_id, order_id, seller_id, seller_agreement_id, mode, preferred_bank, beneficiary_ref, report_version, group_free, account, bik FROM payout_funding_groups WHERE order_id=$5)
        INSERT INTO payout_instructions(id,item_id,order_id,seller_id,mode,bank,source_digest,beneficiary_ref,recipient_digest,amount,report_ref,reserved_by,recipient_version,recipient_name,recipient_inn,recipient_kpp,source_account,source_bik)
        SELECT $1,v.item_id,v.order_id,v.seller_id,v.mode,CASE WHEN v.mode='nominal' THEN v.preferred_bank ELSE coalesce((SELECT bank FROM payout_bank_statements WHERE source_digest=$2 AND beneficiary='' ORDER BY as_of DESC LIMIT 1),v.preferred_bank) END,$2,v.beneficiary_ref,k.recipient_digest,coalesce($7::bigint,v.group_free),v.report_version::text,$3,k.id,sp.legal_name,sp.inn,coalesce(sp.kpp,''),v.account,v.bik
        FROM anchor v JOIN seller_profiles sp ON sp.user_id=v.seller_id JOIN payout_policy p ON p.singleton
        JOIN LATERAL(SELECT id, recipient_digest, usable_after, inn FROM payout_recipient_versions WHERE seller_id=sp.user_id ORDER BY id DESC LIMIT 1) k ON k.usable_after<=now() AND k.inn=sp.inn
        WHERE ($8::uuid IS NULL OR k.id=$8) AND coalesce($7::bigint,v.group_free)<=v.group_free AND coalesce($7::bigint,v.group_free)>=CASE WHEN sp.tax_regime<>'npd' THEN p.min_business
          WHEN v.preferred_bank='tochka' THEN p.min_npd_tochka WHEN v.preferred_bank='tbank' THEN p.min_npd_tbank END AND sp.legal_name<>''
        AND (sp.tax_regime<>'npd' OR EXISTS(SELECT FROM npd_orders n WHERE n.order_id=v.order_id AND n.pilot_id IS NULL) OR (SELECT count(DISTINCT n.kind) FROM npd_orders n JOIN payout_candidates g ON g.order_id=n.order_id
          WHERE n.pilot_id=(SELECT pilot_id FROM npd_orders WHERE order_id=v.order_id) AND
             (g.seller_id,g.seller_agreement_id,g.mode,g.bik,g.account)=(v.seller_id,v.seller_agreement_id,v.mode,v.bik,v.account))=2) AND v.seller_id=$4 AND (v.mode='operating' OR $6)")
        .bind(f.request_id).bind(&source).bind(actor).bind(seller).bind(f.order).bind(nominal_pilot()).bind(limit).bind(version).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(bad(
            "Проверьте принятый отчёт, холд, общий порог по договору и дату проверки реквизитов.",
        ));
    }
    sqlx::query("INSERT INTO payout_allocations(instruction_id,item_id,amount,report_version)
        SELECT $1,item_id,least(free,cap-before_amount)::bigint,report_version FROM (
        SELECT v.item_id,v.free,v.report_version,coalesce($3::bigint,v.group_free) cap,
        sum(v.free) OVER(ORDER BY (v.order_id=$2) DESC,v.paid_at,v.item_id)-v.free AS before_amount
        FROM payout_funding_groups v JOIN payout_funding_groups anchor
        ON anchor.order_id=$2 AND v.seller_id=anchor.seller_id AND v.seller_agreement_id=anchor.seller_agreement_id
        AND (v.mode,v.bik,v.account,v.account_id,v.beneficiary_ref) IS NOT DISTINCT FROM
        (anchor.mode,anchor.bik,anchor.account,anchor.account_id,anchor.beneficiary_ref)) lines WHERE before_amount<cap")
        .bind(f.request_id).bind(f.order).bind(limit).execute(&mut *tx).await?;
    if !sqlx::query_scalar::<_,bool>("SELECT i.amount=(SELECT sum(amount) FROM payout_allocations WHERE instruction_id=i.id) FROM payout_instructions i WHERE i.id=$1")
        .bind(f.request_id).fetch_one(&mut *tx).await? {return Err(bad("Состав начислений изменился. Обновите страницу."));}
    check_funds(&mut tx, f.request_id).await?;
    if intent.is_some() {
        sqlx::query("UPDATE seller_pay_requests SET state='reserved',instruction=id,automatic=$2 WHERE id=$1").bind(f.request_id).bind(automatic).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

async fn locked(tx: &mut Tx<'_>, id: Uuid) -> Result<String, AppError> {
    sqlx::query("SELECT id FROM payout_instructions WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(
        sqlx::query_scalar("SELECT state FROM payout_instruction_status WHERE id=$1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await?,
    )
}
async fn eligible(tx: &mut Tx<'_>, id: Uuid) -> Result<(), AppError> {
    sqlx::query("SELECT o.id FROM orders o JOIN payout_instructions i ON i.order_id=o.id WHERE i.id=$1 FOR UPDATE OF o").bind(id).fetch_one(&mut **tx).await?;
    sqlx::query("SELECT sp.user_id FROM seller_profiles sp JOIN payout_instructions i ON i.seller_id=sp.user_id WHERE i.id=$1 FOR UPDATE OF sp").bind(id).fetch_one(&mut **tx).await?;
    let (problem,review):(Option<String>,bool)=sqlx::query_as("SELECT payout_tax_problem(seller_id),
        payout_needs_approval(id) AND NOT EXISTS(SELECT FROM payout_owner_approvals a WHERE a.instruction_id=i.id
        AND a.business_day=(now() AT TIME ZONE 'Europe/Moscow')::date) FROM payout_instructions i WHERE id=$1")
        .bind(id).fetch_one(&mut **tx).await?;
    if let Some(problem)=problem {return Err(bad(&problem));}
    if review {return Err(bad("Владелец должен подтвердить сумму и получателя выплаты."));}
    check_funds(tx, id).await?;
    let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_instructions i JOIN seller_profiles sp ON sp.user_id=i.seller_id
        WHERE i.id=$1 AND (i.mode='operating' OR $2) AND NOT payout_seller_blocked(i.seller_id)
        AND NOT EXISTS(SELECT FROM payout_bank_postings m WHERE m.document=i.id AND m.direction='debit' AND m.source_digest=i.source_digest)
        AND NOT EXISTS(SELECT FROM payout_allocations a LEFT JOIN payout_candidates v ON v.item_id=a.item_id AND v.report_version=a.report_version
            WHERE a.instruction_id=i.id AND v.item_id IS NULL)
        AND sp.legal_type IN ('ooo','ip','self_employed_npd') AND sp.payout_state='ready' AND sp.verified_at IS NOT NULL AND sp.inn=i.recipient_inn
        AND sp.legal_name=i.recipient_name AND coalesce(sp.kpp,'')=i.recipient_kpp
        AND i.recipient_version=(SELECT id FROM payout_recipient_versions WHERE seller_id=i.seller_id ORDER BY id DESC LIMIT 1))").bind(id).bind(nominal_pilot()).fetch_one(&mut **tx).await?;
    if !valid {
        return Err(bad(
            "Продажа или реквизиты изменились. Сверьте резерв перед передачей.",
        ));
    }
    Ok(())
}
#[derive(Deserialize)]
pub struct Event {
    kind: String,
    evidence: String,
}
pub async fn event(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<Event>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let state = locked(&mut tx, id).await?;
    if !reference(&f.evidence) {
        return Err(bad("Укажите документ или номер обращения банка."));
    }
    if state != f.kind {
        if state=="unknown" && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM payout_bank_attempts WHERE instruction_id=$1 AND created_at>now()-interval '2 minutes')").bind(id).fetch_one(&mut *tx).await?{return Err(bad("Дождитесь ответа на запрос в банк."))}

        if !matches!(
            (state.as_str(), f.kind.as_str()),
            ("reserved", "canceled" | "submitted") | ("submitted" | "exported", "unknown")
        ) {
            return Err(bad("Операция недоступна на этом этапе."));
        }
        if f.kind == "submitted" {
            if !pilot() {
                return Err(bad("Пилот приостановлен."));
            }
            eligible(&mut tx, id).await?;
        }
        sqlx::query("INSERT INTO payout_instruction_events(instruction_id,kind,evidence,actor) VALUES($1,$2,$3,$4)")
            .bind(id).bind(&f.kind).bind(f.evidence.trim()).bind(a.user_id).execute(&mut *tx).await?;
    }
    let notify_meta: Option<(Uuid, i64)> = if state != f.kind && f.kind == "submitted" {
        sqlx::query_as("SELECT seller_id, amount FROM payout_instructions WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    tx.commit().await?;
    if let Some((seller_id, amount_kopecks)) = notify_meta {
        let rub = format!("{}.{:02} ₽", amount_kopecks / 100, (amount_kopecks % 100).abs());
        let _ = crate::services::author_notifications::enqueue_event(
            &s.db,
            seller_id,
            crate::services::author_notifications::AuthorEventKind::Payout,
            Some(&format!("payout_submitted:{id}")),
            &format!("Выплата на {rub} отправлена в банк"),
            "Платёжное поручение передано в обработку банка.",
            "/seller/payouts",
        )
        .await;
    }
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Statement {
    operation: String,
    document: Option<Uuid>,
    kind: Option<String>,
    amount: Option<String>,
    source_bik: Option<String>,
    source_account: Option<String>,
    recipient_bik: Option<String>,
    recipient_account: Option<String>,
    beneficiary: Option<String>,
    date: Option<String>,
}
pub async fn statement(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<Statement>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let state = locked(&mut tx, id).await?;
    if f.document.is_some_and(|doc| doc != id) || !reference(&f.operation) {
        return Err(bad("Проверьте номер операции из выписки."));
    }
    let (source,recipient,cents,date,beneficiary,direction):(String,String,i64,String,String,String)=
        sqlx::query_as("SELECT m.source_digest,m.counterparty_digest,m.amount,(m.booked_at AT TIME ZONE 'Europe/Moscow')::date::text,m.beneficiary,m.direction
            FROM payout_instructions i JOIN payout_bank_postings m ON m.bank=i.bank AND m.source_digest=i.source_digest
            LEFT JOIN payout_bank_return_evidence e ON e.posting_id=m.id
            WHERE i.id=$1 AND coalesce(m.document,e.instruction_id)=i.id AND m.operation=$2 AND m.counterparty_digest IS NOT NULL")
            .bind(id).bind(f.operation.trim()).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Операция для этого распоряжения не найдена в загруженных выписках."))?;
    let kind = if direction == "credit" {
        "returned"
    } else {
        "executed"
    };
    if f.kind.as_deref().is_some_and(|k| k != kind)
        || f.date.as_ref().is_some_and(|d| *d != date)
        || f.amount.as_ref().is_some_and(|a| rubles(a) != Some(cents))
        || f.beneficiary.as_ref().is_some_and(|b| *b != beneficiary)
    {
        return Err(bad("Поля отличаются от выписки банка."));
    }
    for (bik, acct, digest) in [
        (&f.source_bik, &f.source_account, &source),
        (&f.recipient_bik, &f.recipient_account, &recipient),
    ] {
        if bik.is_some() || acct.is_some() {
            if account_digest(bik.as_deref().unwrap_or(""), acct.as_deref().unwrap_or(""))?
                != *digest
            {
                return Err(bad("Реквизиты отличаются от выписки."));
            }
        }
    }
    // Match an imported booked movement. Transcribing the same form twice
    // provides no independent evidence of settlement.
    let matched:Option<(Uuid,String,Uuid,i64)>=sqlx::query_as("SELECT m.id,i.bank,i.seller_id,i.amount FROM payout_instructions i
        JOIN payout_bank_postings m ON m.bank=i.bank AND m.source_digest=i.source_digest
        AND m.counterparty_digest=i.recipient_digest AND m.beneficiary=coalesce(i.beneficiary_ref,'')
        LEFT JOIN payout_bank_return_evidence e ON e.posting_id=m.id
        WHERE i.id=$1 AND coalesce(m.document,e.instruction_id)=i.id AND m.operation=$2 AND m.source_digest=$3 AND m.counterparty_digest=$4 AND m.beneficiary=$5
        AND m.amount=$6 AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date=$7::text::date
        AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date>=(i.reserved_at AT TIME ZONE 'Europe/Moscow')::date
        AND (($8='executed' AND m.direction='debit' AND i.amount=m.amount)
          OR ($8='returned' AND m.direction='credit' AND EXISTS(SELECT FROM payout_statement_matches d
              WHERE d.instruction_id=i.id AND d.kind='executed' AND d.operation=coalesce(m.reverses,e.reverses) AND d.value_date<=$7::text::date)))")
        .bind(id).bind(f.operation.trim()).bind(&source).bind(recipient).bind(&beneficiary).bind(cents).bind(&date)
        .bind(kind).fetch_optional(&mut *tx).await?;
    let (posting, bank, seller, total) = matched.ok_or_else(|| {
        bad("Загрузите выписку и проверьте направление, дату, сумму и связь с исходным платежом.")
    })?;
    sqlx::query("SELECT user_id FROM seller_profiles WHERE user_id=$1 FOR UPDATE")
        .bind(seller)
        .execute(&mut *tx)
        .await?;
    lock_funds(&mut tx, &source).await?;
    let replay:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_statement_matches WHERE instruction_id=$1 AND kind=$2 AND operation=$3)")
        .bind(id).bind(kind).bind(f.operation.trim()).fetch_one(&mut *tx).await?;
    if replay {
        return Ok(Redirect::to(HOME));
    }
    let returning = kind == "returned";
    let prior:i64=sqlx::query_scalar("SELECT coalesce(sum(coalesce(matched_amount,$2)),0)::bigint FROM payout_statement_matches WHERE instruction_id=$1 AND kind='returned'")
        .bind(id).bind(total).fetch_one(&mut *tx).await?;
    let duplicate_debit:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_statement_matches WHERE instruction_id=$1 AND kind='executed')")
        .bind(id).fetch_one(&mut *tx).await?;
    if (!returning && duplicate_debit) || (returning && cents > total - prior) {
        sqlx::query("INSERT INTO payout_incidents(instruction_id,operation,reason) VALUES($1,$2,'Сумма банковских движений превышает распоряжение') ON CONFLICT DO NOTHING")
            .bind(id).bind(f.operation.trim()).execute(&mut *tx).await?;
        tx.commit().await?;
        return Err(bad(
            "Расхождение зарегистрировано. Проверьте сумму в банке.",
        ));
    }
    if !returning && !matches!(state.as_str(), "exported" | "submitted" | "unknown") {
        sqlx::query("INSERT INTO payout_incidents(instruction_id,operation,reason) VALUES($1,$2,'Позднее списание по закрытому или непереданному распоряжению') ON CONFLICT DO NOTHING")
            .bind(id).bind(f.operation.trim()).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO payout_statement_matches(bank,source_digest,operation,value_date,instruction_id,kind,posting_id,matched_amount)
        VALUES($1,$2,$3,$4::text::date,$5,$6,$7,$8)").bind(bank).bind(source).bind(f.operation.trim()).bind(&date)
        .bind(id).bind(kind).bind(posting).bind(cents).execute(&mut *tx).await?;
    if !returning || prior + cents == total {
        sqlx::query("INSERT INTO payout_instruction_events(instruction_id,kind,bank_operation,actor) VALUES($1,$2,$3,$4)")
            .bind(id).bind(kind).bind(f.operation.trim()).bind(a.user_id).execute(&mut *tx).await?;
    }
    sqlx::query("WITH lines AS (SELECT a.*,oi.order_id,coalesce(sum(a.amount) OVER(ORDER BY a.item_id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING),0) AS preceding
         FROM payout_allocations a JOIN order_items oi ON oi.id=a.item_id WHERE instruction_id=$1),
        amounts AS (SELECT *, CASE WHEN $2 THEN least(amount,greatest(0,$3::bigint+$4::bigint-preceding))-least(amount,greatest(0,$3::bigint-preceding)) ELSE -amount END delta FROM lines)
        INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key,note)
        SELECT $5,order_id,'payout_withdrawal',delta,'payout:'||$6::uuid::text||':'||item_id::text,'Сверено с банковской выпиской' FROM amounts WHERE delta<>0")
        .bind(id).bind(returning).bind(prior).bind(cents).bind(seller).bind(posting).execute(&mut *tx).await?;
    tx.commit().await?;
    if !returning || prior + cents == total {
        let rub = format!("{}.{:02} ₽", cents / 100, (cents % 100).abs());
        let (title, summary) = if returning {
            (
                format!("Возврат выплаты {rub} по банковской выписке"),
                "Средства возвращены банком и учтены на балансе автора.",
            )
        } else {
            (
                format!("Выплата {rub} исполнена банком"),
                "Платёж сверен с банковской выпиской.",
            )
        };
        let _ = crate::services::author_notifications::enqueue_event(
            &s.db,
            seller,
            crate::services::author_notifications::AuthorEventKind::Payout,
            Some(&format!("payout_{kind}:{id}:{}", f.operation.trim())),
            &title,
            summary,
            "/seller/payouts",
        )
        .await;
    }
    Ok(Redirect::to(HOME))
}

#[derive(Deserialize)]
pub struct Export {
    recipient_bik: String,
    recipient_account: String,
    bank_name: String,
    correspondent: String,
}
pub async fn export(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<Export>,
) -> Result<Response, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let state = locked(&mut tx, id).await?;
    if !pilot() || !matches!(state.as_str(), "reserved" | "exported") {
        return Err(bad("Передача файла недоступна на этом этапе."));
    }
    eligible(&mut tx, id).await?;
    let dst = account_digest(&f.recipient_bik, &f.recipient_account)?;
    let (num,date,clock,total,name,inn,kpp,src,bik,bank,corr):(i64,String,String,i64,String,String,String,String,String,String,String)=
        sqlx::query_as("SELECT i.document_no,to_char(i.reserved_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),to_char(i.reserved_at AT TIME ZONE 'Europe/Moscow','HH24:MI:SS'),
          i.amount,i.recipient_name,i.recipient_inn,i.recipient_kpp,i.source_account,i.source_bik,b.billing_snapshot#>>'{bank,name}',b.billing_snapshot#>>'{bank,correspondent}'
          FROM payout_instructions i JOIN business_orders b USING(order_id) WHERE i.id=$1 AND i.mode='operating' AND i.recipient_digest=$2")
        .bind(id).bind(dst).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Для файла нужен расчётный счёт и подтверждённые реквизиты получателя."))?;
    if !reference(&name)
        || !reference(&bank)
        || !reference(&f.bank_name)
        || !inn.bytes().chain(kpp.bytes()).all(|b| b.is_ascii_digit())
        || [corr.as_str(), &f.correspondent]
            .iter()
            .any(|n| n.len() != 20 || !n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(bad("Проверьте банковские реквизиты."));
    }
    let amount = format!("{}.{:02}", total / 100, total % 100);
    let account = &f.recipient_account;
    let dest_bik = &f.recipient_bik;
    let dest_bank = f.bank_name.trim();
    let dest_corr = &f.correspondent;
    let text=format!("1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\nОтправитель=Мир OpenCart\nДатаСоздания={date}\nВремяСоздания={clock}\nДатаНачала={date}\nДатаКонца={date}\nРасчСчет={src}\nДокумент=Платежное поручение\nСекцияДокумент=Платежное поручение\nНомер={num}\nДата={date}\nСумма={amount}\nПлательщикСчет={src}\nПлательщик=ООО АЛЬФА - ИТ\nПлательщик1=ООО АЛЬФА - ИТ\nПлательщикИНН=2900000310\nПлательщикКПП=290001001\nПлательщикБанк1={bank}\nПлательщикБИК={bik}\nПлательщикКорсчет={corr}\nПолучательСчет={account}\nПолучатель={name}\nПолучатель1={name}\nПолучательИНН={inn}\nПолучательКПП={kpp}\nПолучательБанк1={dest_bank}\nПолучательБИК={dest_bik}\nПолучательКорсчет={dest_corr}\nВидОплаты=01\nОчередность=5\nНазначениеПлатежа=Перечисление по отчету агента. Распоряжение {id}\nКонецДокумента\nКонецФайла\n").replace('\n',"\r\n");
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT convert_to($1,'WIN1251')")
        .bind(text)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("22P05") {
                bad("Реквизиты содержат символ вне кодировки банковского файла.")
            } else {
                e.into()
            }
        })?;
    let hash = sha256(&bytes);
    let ciphertext = crate::services::oauth_secret::seal(&bytes, &format!("payout-file/{id}"))?;
    if state == "reserved" {
        sqlx::query("INSERT INTO payout_exports(instruction_id,digest) VALUES($1,$2)")
            .bind(id)
            .bind(&hash)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO payout_instruction_events(instruction_id,kind,actor) VALUES($1,'exported',$2)").bind(id).bind(a.user_id).execute(&mut *tx).await?;
    } else if sqlx::query_scalar::<_, String>(
        "SELECT digest FROM payout_exports WHERE instruction_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?
        != hash
    {
        return Err(bad(
            "Реквизиты отличаются от первой выгрузки. Сверьте исходный файл.",
        ));
    }
    sqlx::query("INSERT INTO payout_archives VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(ciphertext)
        .execute(&mut *tx)
        .await?;
    super::payouts::audit(
        &mut tx,
        a.user_id,
        "download_1c",
        serde_json::json!({"instruction":id,"sha256":hash}),
    )
    .await?;
    tx.commit().await?;
    Ok(file_response(bytes))
}
// POST is guarded by the same owner step-up as the first export. An optional
// original restores old hash-only archives, even after dispatch is disabled.
pub async fn archive(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    mut upload: axum::extract::Multipart,
) -> Result<Response, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let (hash,encrypted):(String,Option<Vec<u8>>)=sqlx::query_as("SELECT e.digest,a.ciphertext FROM payout_exports e LEFT JOIN payout_archives a USING(instruction_id) WHERE e.instruction_id=$1 FOR UPDATE OF e")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    let context = format!("payout-file/{id}");
    let bytes = if let Some(row) = encrypted {
        crate::services::oauth_secret::open(&row, &context)?
    } else {
        let field = upload
            .next_field()
            .await
            .map_err(|_| bad("Выберите исходный файл."))?
            .ok_or_else(|| bad("Для старой выгрузки приложите исходный файл."))?;
        let bytes = field
            .bytes()
            .await
            .map_err(|_| bad("Не удалось прочитать файл."))?
            .to_vec();
        if sha256(&bytes) != hash {
            return Err(bad("Хеш отличается от первой выгрузки."));
        }
        sqlx::query("INSERT INTO payout_archives VALUES($1,$2)")
            .bind(id)
            .bind(crate::services::oauth_secret::seal(&bytes, &context)?)
            .execute(&mut *tx)
            .await?;
        bytes
    };
    if sha256(&bytes) != hash {
        return Err(bad("Архив не прошёл проверку целостности."));
    }
    super::payouts::audit(
        &mut tx,
        a.user_id,
        "read_payout_archive",
        serde_json::json!({"instruction":id}),
    )
    .await?;
    tx.commit().await?;
    Ok(file_response(bytes))
}
fn file_response(bytes: Vec<u8>) -> Response {
    no_store((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=miropencart-payment.txt",
            ),
        ],
        bytes,
    ))
}

pub(super) async fn lock_funds(tx: &mut Tx<'_>, source: &str) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 347527))")
        .bind(source)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn check_funds(tx: &mut Tx<'_>, id: Uuid) -> Result<(), AppError> {
    let source: String =
        sqlx::query_scalar("SELECT source_digest FROM payout_instructions WHERE id=$1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await?;
    lock_funds(tx, &source).await?;
    let ok:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM payout_instructions i
        CROSS JOIN LATERAL (SELECT '' AS beneficiary UNION SELECT i.beneficiary_ref WHERE i.beneficiary_ref IS NOT NULL) scope
        LEFT JOIN LATERAL(SELECT id, as_of, closing FROM payout_bank_statements WHERE source_digest=i.source_digest AND bank=i.bank AND beneficiary=scope.beneficiary ORDER BY as_of DESC LIMIT 1) f ON true
        WHERE i.id=$1 AND (f.id IS NULL OR f.as_of<now()-interval '1 day' OR f.closing
        +coalesce((SELECT sum(CASE WHEN m.direction='credit' THEN m.amount ELSE -m.amount END) FROM payout_bank_postings m
          WHERE m.bank=i.bank AND m.source_digest=i.source_digest AND m.booked_at>f.as_of AND (scope.beneficiary='' OR m.beneficiary=scope.beneficiary)),0)
        <(SELECT coalesce(sum(s.amount),0) FROM payout_instruction_status s WHERE s.source_digest=i.source_digest
          AND (scope.beneficiary='' OR s.beneficiary_ref=scope.beneficiary) AND s.state IN ('reserved','exported','submitted','unknown')
          AND NOT EXISTS(SELECT FROM payout_bank_postings m WHERE m.bank=s.bank AND m.source_digest=s.source_digest AND m.document=s.id
          AND m.direction='debit' AND m.amount=s.amount AND m.counterparty_digest=s.recipient_digest AND m.beneficiary=coalesce(s.beneficiary_ref,'')))))")
        .bind(id).fetch_one(&mut **tx).await?;
    if !ok {
        return Err(bad(
            "Сверьте банк и остаток по этому счёту и бенефициару за последние сутки. Денег должно хватать на все резервы.",
        ));
    }
    Ok(())
}
#[derive(Deserialize)]
pub struct DraftRecipient {
    recipient_account: String,
    recipient_bik: String,
}
pub async fn bank_draft(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<DraftRecipient>,
) -> Result<Redirect, AppError> {
    use crate::services::payout_bank::{BankClient, Draft};
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    if !pilot() {
        return Err(bad("Боевой пилот закрыт."));
    }
    let state = locked(&mut tx, id).await?;
    if state != "reserved" {
        return Err(bad("Распоряжение уже обработано. Проверьте статус."));
    }
    let digest = account_digest(&f.recipient_bik, &f.recipient_account)?;
    eligible(&mut tx, id).await?;
    let (bank,number,date,amount,source,bik,name,inn,kpp):(String,i64,String,i64,String,String,String,String,String)=
        sqlx::query_as("SELECT bank,document_no,(now() AT TIME ZONE 'Europe/Moscow')::date::text,amount,source_account,source_bik,recipient_name,recipient_inn,recipient_kpp
            FROM payout_instructions WHERE id=$1 AND recipient_digest=$2 AND mode='operating'")
        .bind(id).bind(digest).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Проверьте реквизиты и схему выплаты."))?;
    let client = BankClient::new(&bank).await.map_err(|_| {
        bad("Подключите в серверных секретах токен создания черновиков для этого банка.")
    })?;
    let doc = Draft {
        bank: &bank,
        id,
        number,
        date: &date,
        amount,
        source: &source,
        source_bik: &bik,
        name: &name,
        inn: &inn,
        kpp: &kpp,
        recipient: &f.recipient_account,
        recipient_bik: &f.recipient_bik,
    };
    let body = doc
        .body()
        .map_err(|_| bad("Проверьте формат банковского документа."))?;
    // Record uncertainty before crossing the network. A crash or timeout cannot
    // cause a second create or unlock the file-export channel.
    sqlx::query("INSERT INTO payout_bank_attempts(instruction_id,bank,payload_sha256,requested_by) VALUES($1,$2,$3,$4)")
        .bind(id).bind(&bank).bind(sha256(body.to_string().as_bytes())).bind(a.user_id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO payout_instruction_events(instruction_id,kind,actor,evidence) VALUES($1,'unknown',$2,'Ожидаем номер банковского черновика')")
        .bind(id).bind(a.user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    // A non-success (including malformed responses) leaves the reserve intact.
    let result = client.draft(id, &body).await;
    let outcome = match &result {
        Ok(_) => "Банк присвоил номер черновику".to_owned(),
        Err(err) => match err.downcast_ref::<reqwest::Error>() {
            Some(e) if e.is_timeout() => "Превышено время ожидания ответа банка".to_owned(),
            Some(e) => match e.status() {
                Some(status) => format!("Ответ банка HTTP {}", status.as_u16()),
                None => "Ошибка соединения с банком".to_owned(),
            },
            None => "Банк не вернул ожидаемый номер черновика".to_owned(),
        },
    };
    let mut tx = s.db.begin().await?;
    let state = locked(&mut tx, id).await?;
    sqlx::query("INSERT INTO payout_bank_results(instruction_id,outcome) VALUES($1,$2)")
        .bind(id)
        .bind(outcome)
        .execute(&mut *tx)
        .await?;
    if let Ok(reference) = result {
        if state == "unknown" {
            sqlx::query("INSERT INTO payout_instruction_events(instruction_id,kind,bank_operation,actor) VALUES($1,'submitted',$2,$3)")
                .bind(id).bind(reference).bind(a.user_id).execute(&mut *tx).await?;
        } else {
            super::payouts::audit(
                &mut tx,
                a.user_id,
                "late_draft_reference",
                serde_json::json!({"instruction":id,"document":reference}),
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
