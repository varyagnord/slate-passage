use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
    media::seller_id,
    payout_treasury,
    payouts::{amount, bad},
    visitor::no_store,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::payouts::{nonnegative_rubles, rubles},
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Multipart, State},
    http::{HeaderMap, header},
    response::{Redirect, Response},
};
use miropencart_templates::exchange::{PayPanel, Treasury};
use serde::Deserialize;
use uuid::Uuid;
const HOME: &str = "/admin/treasury";
const SELLER: &str = "/seller/payouts";
fn label(state: &str) -> &'static str {
    match state {
        "queued" => "В очереди",
        "cancelled" => "Отменена",
        "reserved" => "Сумма зарезервирована",
        "review" => "На проверке",
        _ => super::payouts::status(state),
    }
}

pub(super) async fn author(s: &AppState, id: Uuid) -> Result<PayPanel, AppError> {
    let cadence = sqlx::query_scalar("SELECT cadence FROM seller_pay_schedule WHERE seller=$1")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .unwrap_or_else(|| "manual".to_string());
    let options=sqlx::query_as::<_,(Uuid,String,i64,i64)>("SELECT order_id,preferred_bank,amount,minimum FROM seller_pay_options WHERE seller_id=$1 AND minimum IS NOT NULL ORDER BY amount DESC").bind(id).fetch_all(&s.db).await?
.into_iter().map(|(id,bank,n,m)|(id.to_string(),bank,amount(n),amount(m),n>=m,format!("{}.{:02}",n/100,n%100))).collect();
    let rows=sqlx::query_as::<_,(Uuid,String,i64,String)>("SELECT r.id,to_char(requested_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),r.amount,coalesce(i.state,r.state) FROM seller_pay_requests r LEFT JOIN payout_instruction_status i ON i.id=r.instruction WHERE r.seller=$1 ORDER BY requested_at DESC LIMIT 20").bind(id).fetch_all(&s.db).await?;
    let busy = rows
        .iter()
        .any(|r| matches!(r.3.as_str(), "queued" | "review"));
    let history = rows
        .into_iter()
        .map(|(id, d, n, t)| {
            (
                id.to_string(),
                d,
                amount(n),
                label(&t),
                matches!(t.as_str(), "queued" | "review"),
            )
        })
        .collect();
    Ok(PayPanel {
        cadence,
        options,
        history,
        busy,
        enabled: payout_treasury::pilot(),
        key: Uuid::now_v7().to_string(),
    })
}

#[derive(Deserialize)]
pub struct Request {
    action: String,
    cadence: Option<String>,
    id: Option<Uuid>,
    order: Option<Uuid>,
    sum: Option<String>,
}
pub async fn request(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<Request>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let uid = seller_id(&s, &headers).await?;
    let err = || bad("Проверьте сумму, порог выплаты и состояние заявки. Обновите страницу.");
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT 1 FROM seller_profiles WHERE user_id=$1 FOR UPDATE")
        .bind(uid)
        .fetch_one(&mut *tx)
        .await?;
    match f.action.as_str(){
"schedule" if payout_treasury::pilot()=>{
let v=f.cadence.filter(|v|matches!(v.as_str(),"manual"|"weekly"|"monthly")).ok_or_else(err)?;
sqlx::query("INSERT INTO seller_pay_schedule(seller,cadence) VALUES($1,$2) ON CONFLICT(seller) DO UPDATE SET cadence=$2,changed_at=now()").bind(uid).bind(v).execute(&mut *tx).await?;
},
"cancel"=>{
if sqlx::query("UPDATE seller_pay_requests SET state='cancelled' WHERE id=$1 AND seller=$2 AND state IN ('queued','review')").bind(f.id.ok_or_else(err)?).bind(uid).execute(&mut *tx).await?.rows_affected()!=1{return Err(err())}
},
"request" if payout_treasury::pilot()=>{
let id=f.id.ok_or_else(err)?;
let order=f.order.ok_or_else(err)?;
let sum=f.sum.as_deref().and_then(rubles).ok_or_else(err)?;
let saved=sqlx::query("INSERT INTO seller_pay_requests(id,seller,anchor_id,amount,cadence,recipient_version)
 SELECT $1,$2,$3,$4,'manual',recipient FROM seller_pay_options WHERE seller_id=$2 AND order_id=$3 AND $4 BETWEEN minimum AND amount ON CONFLICT DO NOTHING")
.bind(id).bind(uid).bind(order).bind(sum).execute(&mut *tx).await?;
if saved.rows_affected()==0 && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM seller_pay_requests WHERE id=$1 AND seller=$2 AND anchor_id=$3 AND amount=$4)").bind(id).bind(uid).bind(order).bind(sum).fetch_one(&mut *tx).await? {return Err(err())}
},_=>return Err(err())}
    tx.commit().await?;
    Ok(Redirect::to(SELLER))
}

async fn cycle(s: &AppState) -> Result<(), AppError> {
    sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target)
        SELECT 'cp-review:'||b.batch,'Проверьте доход по возмещению в КУДиР','/admin/treasury'
        FROM cp_batches b LEFT JOIN cp_tax_reviews t USING(batch) WHERE t.batch IS NULL AND b.created_at<now()-interval '24 hours'
        UNION ALL SELECT 'cp-reversal:'||b.batch,'Банк отменил возмещение. Приостановите расчёты и проверьте реестр','/admin/treasury'
        FROM cp_batches b JOIN payout_bank_postings m ON m.id=b.posting JOIN payout_bank_postings x
        ON x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation
        ON CONFLICT DO NOTHING").execute(&s.db).await?;
    if !payout_treasury::pilot() {
        return Ok(());
    }
    sqlx::query("WITH today AS (SELECT (now() AT TIME ZONE 'Europe/Moscow')::date AS d),
 due AS (SELECT p.seller,p.cadence,date_trunc(CASE WHEN p.cadence='weekly' THEN 'week' ELSE 'month' END,d::timestamp)::date AS period
 FROM seller_pay_schedule p CROSS JOIN today WHERE p.cadence<>'manual' AND (p.changed_at AT TIME ZONE 'Europe/Moscow')::date <
 date_trunc(CASE WHEN p.cadence='weekly' THEN 'week' ELSE 'month' END,d::timestamp)::date
 AND EXISTS(SELECT FROM payout_calendar WHERE working AND day=d)
 AND NOT EXISTS(SELECT FROM seller_pay_requests r WHERE r.seller=p.seller AND r.state IN ('queued','review')))
 INSERT INTO seller_pay_requests(id,seller,anchor_id,amount,cadence,period,recipient_version)
 SELECT uuidv7(),d.seller,g.order_id,g.amount,d.cadence,d.period,g.recipient FROM due d JOIN LATERAL
 (SELECT order_id, amount, recipient FROM seller_pay_options WHERE seller_id=d.seller AND amount>=minimum ORDER BY amount DESC,order_id LIMIT 1) g ON true
 ON CONFLICT DO NOTHING").execute(&s.db).await?;
    sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target) SELECT 'pay:'||id::text,'Новая заявка на выплату','/admin/treasury' FROM seller_pay_requests WHERE state='queued' ON CONFLICT DO NOTHING").execute(&s.db).await?;
    if std::env::var("PAYOUT_AUTO_RESERVE").as_deref() != Ok("1") {
        return Ok(());
    }
    let rows=sqlx::query_as::<_,(Uuid,Uuid)>("WITH due AS (SELECT id FROM seller_pay_requests WHERE state='queued' AND next_attempt<=now() ORDER BY next_attempt LIMIT 12 FOR UPDATE SKIP LOCKED)
UPDATE seller_pay_requests r SET next_attempt=now()+interval '10 minutes' FROM due WHERE r.id=due.id RETURNING r.id,r.anchor_id").fetch_all(&s.db).await?;
    for (id, order) in rows {
        if payout_treasury::reserve_checked(s, None, id, order)
            .await
            .is_err()
        {
            sqlx::query(
                "UPDATE seller_pay_requests SET state='review' WHERE id=$1 AND state='queued'",
            )
            .bind(id)
            .execute(&s.db)
            .await?;
        }
    }
    Ok(())
}
#[derive(Deserialize)]
struct BankHealth {
    checked:i64, token_until:i64, certificate_ok:bool, secret_since:i64, pending:bool,
}

async fn bank_health()->(&'static str,bool) {
    if std::env::var("PAYOUT_SBER_STATEMENT_TOKEN_FILE").as_deref()!=Ok("/run/miro-services/sber-read.token"){
        return ("",false);
    }
    let now=time::OffsetDateTime::now_utc().unix_timestamp();
    let Ok(data)=tokio::fs::read("/run/miro-services/sber-health.json").await else{
        return ("Сбер · нет отчёта службы обновления доступа.",true)
    };
    let Ok(h)=serde_json::from_slice::<BankHealth>(&data) else{return ("Сбер · проверьте отчёт службы доступа.",true)};
    if h.pending {return ("Сбер · требуется сверка смены секрета. Повторный выпуск остановлен.",true)}
    if !h.certificate_ok {return ("Сбер · проверьте и продлите сертификат подключения.",true)}
    if h.checked<now-1200 || h.checked>now+60 || h.token_until<=now || h.secret_since<now-30*86400 {
        return ("Сбер · проверьте срок доступа к выпискам и службу обновления.",true)
    }
    ("Сбер · доступ к выпискам действует. Автообновление включено.",false)
}

async fn alerts(s:&AppState)->Result<(),AppError>{
    let (title,issue)=bank_health().await;
    if issue {
        sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target)
            VALUES('sber-health:'||(now() AT TIME ZONE 'Europe/Moscow')::date::text,$1,'/admin/treasury')
            ON CONFLICT DO NOTHING").bind(title).execute(&s.db).await?;
    }
    sqlx::query("INSERT INTO payout_owner_notices(dedup,title,target)
        SELECT 'refund-delay:'||r.id,'Возврат ожидает подтверждения более пяти часов. Сверьте операцию.',
        '/admin/payments/refunds?order='||r.order_id
        FROM cloudpayments_refund_requests r WHERE r.status='sent' AND r.created_at<now()-interval '5 hours'
        AND NOT EXISTS(SELECT FROM payout_owner_notices WHERE dedup='refund-delay:'||r.id)
        ON CONFLICT DO NOTHING").execute(&s.db).await?;
    Ok(())
}

mod inbox;
pub async fn credit_worker(s:AppState){
    let mut ofd_tick=0;

    loop {
        if super::cp_credits::collect(&s).await.is_err(){tracing::warn!("Settlement evidence refresh delayed");}
        if inbox::tick(&s).await.is_err(){tracing::warn!("Reimbursement monitor deferred");}
        if ofd_tick==0 && super::fiscal_review::sync(&s).await.is_err(){tracing::warn!("Kontur OFD synchronization deferred");}
        ofd_tick=(ofd_tick+1)%15;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

pub async fn worker(s: AppState) {
    loop {

        if alerts(&s).await.is_err() { tracing::warn!("Treasury notification deferred"); }
        if super::cloud_refunds::reconcile(&s).await.is_err() {
            tracing::warn!("Refund status reconciliation deferred");
        }
        if cycle(&s).await.is_err() {
            tracing::warn!("Payout queue requires review");
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

const HEADER: &str =
    "batch_id,settled_on,transaction_id,order_id,kind,gross_kopecks,fee_kopecks,net_kopecks";
fn parse(raw: &str) -> Result<(String, String, serde_json::Value), AppError> {
    let err = || {
        bad(
            "Нужен один реестр CloudPayments с заголовком, датой и суммами в копейках. Проверьте столбцы и повторы.",
        )
    };
    let mut lines = raw.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some(HEADER) {
        return Err(err());
    }
    let mut key = None;
    let mut seen = std::collections::HashSet::new();
    let mut data = vec![];
    for row in lines {
        let fields = row.split(',').collect::<Vec<_>>();
        let [batch, date, op, order, kind, g, f, n] = fields.as_slice() else {
            return Err(err());
        };
        if key.get_or_insert((*batch, *date)) != &(*batch, *date)
            || batch.len() > 80
            || !batch
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !batch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || op.is_empty()
            || op.len() > 30
            || op.starts_with('0')
            || !op.bytes().all(|x| x.is_ascii_digit())
            || !seen.insert(*op)
            || seen.len() > 10000
        {
            return Err(err());
        }
        time::Date::parse(
            date,
            time::macros::format_description!("[year]-[month]-[day]"),
        )
        .map_err(|_| err())?;
        let id = Uuid::parse_str(order).map_err(|_| err())?;
        let num = |s: &str| {
            s.parse::<i64>()
                .ok()
                .filter(|v| v.unsigned_abs() <= 100_000_000_000_000)
                .ok_or_else(err)
        };
        let (gross, fee, net) = (num(g)?, num(f)?, num(n)?);
        if !matches!((*kind, gross), ("payment", 1..) | ("refund", ..=-1))
            || gross - fee != net
            || fee.unsigned_abs() > gross.unsigned_abs()
            || fee < 0 && gross > 0
        {
            return Err(err());
        }
        data.push(serde_json::json!({"op":op,"sale":id,"gross":gross,"fee":fee,"net":net}));
    }
    let (b, d) = key.ok_or_else(err)?;
    Ok((b.into(), d.into(), serde_json::Value::Array(data)))
}

// A reimbursement account and the account funding seller payouts are
// independent. Never infer one from the other or change a signed payout route.
pub(super) fn reimbursement_account() -> Result<Option<(String,String)>,AppError> {
    let accounts=std::env::var("PAYOUT_SBER_STATEMENT_ACCOUNTS").unwrap_or_default();
    let pin=std::env::var("CLOUDPAYMENTS_SBER_ACCOUNT_DIGEST").unwrap_or_default();
    if accounts.is_empty() && pin.is_empty() { return Ok(None); }
    match_sber(&accounts,&pin).map(Some)
}

fn match_sber(accounts:&str,pin:&str) -> Result<(String,String),AppError> {
    accounts.split(',').take(16).find_map(|pair| {
        let (bik,number)=pair.trim().split_once(':')?;
        let digest=payout_treasury::account_digest(bik,number).ok()?;
        (digest==pin).then(||(digest,number[16..].to_string()))
    }).ok_or_else(||bad("Счёт возмещений CloudPayments не совпадает с настройками выписки Сбера."))
}

#[derive(Deserialize)]
pub struct Destination {
    revision: i64,
    choice: String,
    verified: String,
}

struct Route {
    bank: String,
    digest: String,
    label: String,
}

fn registered() -> Vec<Route> {
    let mut routes = Vec::new();
    for (bank, title) in [("sber","Сбер"),("tochka","Точка"),("tbank","Т-Банк")] {
        let config = format!("PAYOUT_{}_STATEMENT_ACCOUNTS",bank.to_ascii_uppercase());
        for entry in std::env::var(config).unwrap_or_default().split(',').take(16) {
            let Some((bik,n)) = entry.trim().split_once(':') else {continue};
            let Ok(digest) = payout_treasury::account_digest(bik,n) else {continue};
            routes.push(Route{bank:bank.into(),digest,label:format!("{title} · •••• {}",&n[16..])});
        }
    }
    routes
}

pub(super) async fn selected(db:&mut sqlx::PgConnection) -> Result<(i64,Option<(String,String)>),AppError> {
    if let Some((rev,b,d))=sqlx::query_as::<_,(i64,String,String)>("SELECT revision,bank,digest FROM cp_destinations ORDER BY revision DESC LIMIT 1").fetch_optional(&mut *db).await? {
        return Ok((rev,Some((b,d))));
    }
    Ok((0,reimbursement_account()?.map(|(d,_)|("sber".into(),d))))
}

async fn destination(db:&mut sqlx::PgConnection) -> Result<(i64,Option<Route>),AppError> {
    let (rev,choice)=selected(db).await?;
    let Some((b,d))=choice else {return Ok((rev,None))};
    Ok((rev,Some(registered().into_iter().find(|r|r.bank==b && r.digest==d)
        .ok_or_else(||bad("Выбранный счёт отсутствует в настройках выписок."))?)))
}

const RECENT:&str="SELECT EXISTS(SELECT FROM payout_bank_statements WHERE bank=$1 AND source_digest=$2
 AND bank_api AND beneficiary='' AND as_of BETWEEN now()-interval '36 hours' AND now()+interval '1 minute')";

pub async fn change_destination(State(s):State<AppState>,Extension(a):Extension<AdminSession>,
    headers:HeaderMap,Form(f):Form<Destination>) -> Result<Redirect,AppError> {
    require_same_origin(&s,&headers)?;
    let mut tx=admin_access::management(&s,a).await?;
    super::payouts::strong(&mut tx,a).await?;
    sqlx::query("LOCK TABLE cp_destinations IN EXCLUSIVE MODE").execute(&mut *tx).await?;
    let (rev,old)=selected(&mut tx).await?;
    let err=||bad("Проверьте счёт, подтверждение и свежесть выписки. Обновите страницу.");
    let route=registered().into_iter().find(|r|format!("{}/{}",r.bank,r.digest)==f.choice).ok_or_else(err)?;
    if rev!=f.revision || f.verified!="yes" || old.as_ref().is_some_and(|(b,d)|*b==route.bank && *d==route.digest)
        || !sqlx::query_scalar::<_,bool>(RECENT).bind(&route.bank).bind(&route.digest).fetch_one(&mut *tx).await? {
        return Err(err());
    }
    sqlx::query("INSERT INTO cp_destinations(revision,bank,digest,actor) VALUES($1,$2,$3,$4)")
        .bind(rev+1).bind(route.bank).bind(route.digest).bind(a.user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/treasury#cp-reimbursements"))
}

pub async fn import(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
    mut file: Multipart,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    super::payouts::owner(a)?;
    let err = || {
        bad("Проверьте банковскую операцию, сумму, дату и состав возмещения. Реестр не сохранён.")
    };
    let (mut posting, mut csv, mut payer) = (None, None, None);
    while let Some(v) = file.next_field().await.map_err(|_| err())? {
        match v.name() {
            Some("payer") if payer.is_none() => payer = Some(v.text().await.map_err(|_| err())?),
            Some("posting") if posting.is_none() => {
                posting = Some(v.text().await.map_err(|_| err())?)
            }
            Some("csv") if csv.is_none() => {
                csv = Some(
                    String::from_utf8(v.bytes().await.map_err(|_| err())?.to_vec())
                        .map_err(|_| err())?,
                )
            }
            _ => return Err(err()),
        }
    }
    let csv=csv.unwrap_or_default();
    let raw=posting.ok_or_else(err)?;
    let payer=payer.ok_or_else(err)?;
    let mut tx = admin_access::management(&s, a).await?;
    let (batch,date,rows,other)=if csv.trim().is_empty(){
        let id=Uuid::parse_str(&raw).map_err(|_|err())?;
        // Never net multiple gateways or infer foreign sales from the difference.
        let (day,rows,other)=sqlx::query_as::<_,(String,serde_json::Value,serde_json::Value)>("SELECT e.payday::text,
            coalesce(jsonb_agg(jsonb_build_object('op',e.operation,'sale',e.sale,'gross',e.gross,'fee',e.fee,'net',e.net)) FILTER (WHERE e.sale IS NOT NULL),'[]'),
            coalesce(jsonb_agg(jsonb_build_object('op',e.operation,'site',e.site,'gross',e.gross,'fee',e.fee,'net',e.net)) FILTER (WHERE e.sale IS NULL),'[]')
            FROM cp_advice_lines e JOIN payout_bank_postings m ON m.id=$1 AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date=e.payday
            GROUP BY e.payday,m.amount HAVING count(*)<=10000 AND count(DISTINCT gateway)=1 AND sum(e.net)=m.amount
            AND count(DISTINCT e.operation::text)=count(*) AND bool_and(e.income IS NOT NULL)
            AND NOT EXISTS(SELECT FROM cp_credit_evidence u WHERE u.net IS NULL AND NOT EXISTS(SELECT FROM cp_lines WHERE operation=u.operation))")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(err)?;
        (format!("api-{id}"),day,rows,other)
    }else if csv.trim_start_matches('\u{feff}').starts_with("Номер;"){
        super::cp_credits::report(&csv).ok_or_else(err)?
    }else{
        let (b,d,rows)=parse(&csv)?;
        (b,d,rows,serde_json::json!([]))
    };
    let foreign=other.as_array().ok_or_else(err)?;
    let foreign_net=foreign.iter().try_fold(0i64,|sum,v|sum.checked_add(v["net"].as_i64()?)).ok_or_else(err)?;
    let count = rows.as_array().ok_or_else(err)?.len();
    sqlx::query("LOCK TABLE cp_destinations IN SHARE MODE").execute(&mut *tx).await?;
    let (_,route)=destination(&mut tx).await?;
    let source=route.as_ref().map(|r|r.digest.as_str());
    let bank=route.as_ref().map(|r|r.bank.as_str());

    let posting=if raw=="auto" {
        let net=rows.as_array().ok_or_else(err)?.iter().try_fold(foreign_net,|sum,v|sum.checked_add(v["net"].as_i64()?)).ok_or_else(err)?;
        let candidates=sqlx::query_scalar::<_,Uuid>("SELECT m.id FROM payout_bank_postings m
            JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api AND st.bank=m.bank AND st.source_digest=m.source_digest
            WHERE m.bank=$1 AND m.source_digest=$2 AND st.beneficiary='' AND m.beneficiary='' AND m.amount=$3 AND m.currency='RUB'
              AND m.counterparty_inn=$4 AND m.direction='credit' AND m.reverses IS NULL AND m.document IS NULL
              AND m.booked_at >= $5::text::date::timestamp AT TIME ZONE 'Europe/Moscow'
              AND m.booked_at < ($5::text::date+1)::timestamp AT TIME ZONE 'Europe/Moscow' LIMIT 2")
            .bind(bank).bind(source).bind(net).bind(&payer).bind(&date).fetch_all(&mut *tx).await?;
        let [id]=candidates.as_slice() else { return Err(bad("Нет единственного совпадения. Сверьте выписку и выберите поступление вручную.")) };
        *id
    } else { Uuid::parse_str(&raw).map_err(|_|err())? };
    let added=sqlx::query("INSERT INTO cp_batches(batch,settled,posting,imported_by)
SELECT $1,$2::text::date,m.id,$4 FROM payout_bank_postings m JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api
WHERE m.id=$3 AND m.currency='RUB' AND NOT EXISTS(SELECT FROM exchange_agent_matches WHERE posting_id=m.id)
AND ($6::text IS NULL OR (m.bank=$7 AND m.source_digest=$6 AND st.bank=m.bank AND st.source_digest=m.source_digest AND st.beneficiary=''))
AND m.counterparty_inn=$5 AND $5 ~ '^[0-9]{10}$' AND m.direction='credit' AND m.beneficiary='' AND m.document IS NULL AND m.reverses IS NULL
AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date=$2::text::date AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation)
ON CONFLICT DO NOTHING").bind(&batch).bind(&date).bind(posting).bind(a.user_id).bind(payer).bind(source).bind(bank).execute(&mut *tx).await.map_err(|_|err())?;
    if added.rows_affected() != 1 {
        return Err(err());
    }
    if !foreign.is_empty(){
        let added=sqlx::query("INSERT INTO cp_other_sites(operation,batch,site,gross,fee,net)
          SELECT x.op,$1,x.site,x.gross,x.fee,x.net FROM jsonb_to_recordset($2) x(op text,site text,gross bigint,fee bigint,net bigint)
          WHERE NOT EXISTS(SELECT FROM cp_expected e WHERE e.operation=x.op)
          AND NOT EXISTS(SELECT FROM cp_lines l WHERE l.operation=x.op)
          AND NOT EXISTS(SELECT FROM cp_site_evidence e WHERE e.operation=x.op AND (e.site<>x.site OR e.gross<>x.gross OR e.net<>x.net)) ON CONFLICT DO NOTHING")
          .bind(&batch).bind(&other).execute(&mut *tx).await?;
        if added.rows_affected()!=foreign.len() as u64{return Err(err())}
    }
    let n=sqlx::query("INSERT INTO cp_lines(operation,batch,sale,gross,acquiring,net,model,income,principal)
SELECT x.op,$1,x.sale,x.gross,x.fee,x.net,e.model,e.income,x.gross-e.income FROM jsonb_to_recordset($2) x(op text,sale uuid,gross bigint,fee bigint,net bigint)
JOIN cp_expected e ON e.operation=x.op AND e.sale=x.sale AND e.gross=x.gross
WHERE NOT EXISTS(SELECT FROM cp_other_sites o WHERE o.operation=x.op)
AND NOT EXISTS(SELECT FROM cp_credit_evidence c WHERE c.operation=x.op AND c.net IS NOT NULL AND (c.fee<>x.fee OR c.net<>x.net))
ON CONFLICT DO NOTHING")
.bind(&batch).bind(&rows).execute(&mut *tx).await?;
    if n.rows_affected()!=count as u64||!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM cp_summary c JOIN payout_bank_postings m ON m.id=c.posting AND c.net=m.amount WHERE c.batch=$1)").bind(&batch).fetch_one(&mut *tx).await?{return Err(err())}
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Review {
    batch: String,
    income: Option<i64>,
    rubles: Option<String>,
    verified: Option<String>,
}
pub async fn review(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Review>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, a).await?;
    let actual=match (f.rubles,f.income) {
        (Some(input),None)=>{let raw=input.trim();let n=nonnegative_rubles(raw.strip_prefix('-').unwrap_or(raw)).ok_or_else(||bad("Укажите сумму в рублях."))?;
            if raw.starts_with('-'){-n}else{n}},
        (None,Some(old))=>old,
        _=>return Err(bad("Укажите одну сумму.")),
    };
    if f.verified.as_deref()!=Some("yes")||sqlx::query("INSERT INTO cp_tax_reviews(batch,reviewer,income) SELECT batch,$2,income FROM treasury_checks WHERE batch=$1 AND NOT reversed AND income=$3 ON CONFLICT DO NOTHING").bind(&f.batch).bind(a.user_id).bind(actual).execute(&mut *tx).await?.rows_affected()!=1{return Err(bad("Сумма дохода не совпала или реестр уже проверен."))}
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Compare {
    values: String,
    verified: Option<String>,
}
pub async fn compare(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Compare>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, a).await?;
    let error = || {
        bad(
            "Проверьте номера реестров, фактические суммы и повторные строки. Ни одна новая сверка не сохранена.",
        )
    };
    if f.verified.as_deref() != Some("yes")
        || f.values.trim().is_empty()
        || f.values.lines().count() > 250
    {
        return Err(error());
    }
    let mut seen = std::collections::BTreeMap::new();
    for row in f.values.trim().lines() {
        let (id, raw) = row.trim().split_once([';', '\t']).ok_or_else(error)?;
        let raw = raw.trim();
        let sum = nonnegative_rubles(raw.strip_prefix('-').unwrap_or(raw)).ok_or_else(error)?;
        let sum = if raw.starts_with('-') { -sum } else { sum };
        if id.len() > 80 || seen.insert(id.trim(), sum).is_some() {
            return Err(error());
        }
    }
    for (id, sum) in seen {
        let result=sqlx::query("INSERT INTO cp_tax_reviews(batch,reviewer,income)
        SELECT batch,$2,income FROM treasury_checks WHERE batch=$1 AND income=$3 AND NOT reversed AND NOT mixed AND NOT cross_period AND NOT EXISTS(SELECT FROM cp_other_sites WHERE batch=$1) ON CONFLICT DO NOTHING")
        .bind(id).bind(a.user_id).bind(sum).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(error());
        }
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
pub async fn refresh(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    headers: HeaderMap,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, a).await?;
    sqlx::query(
        "INSERT INTO treasury_refresh(requested_by) VALUES($1)
        ON CONFLICT(singleton) DO UPDATE SET requested_at=now(),requested_by=excluded.requested_by
        WHERE treasury_refresh.requested_at<=now()-interval '5 minutes'",
    )
    .bind(a.user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

// One settlement per line. Do not mix gross turnover, cash and tax revenue.
pub async fn register(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Response, AppError> {
    let mut tx = admin_access::management(&s, a).await?;
    let rows=sqlx::query_scalar::<_,String>("SELECT concat_ws(';',settled::text,batch,bank,lines,
        replace((gross::numeric/100)::numeric(22,2)::text,'.',','),
        replace((acquiring::numeric/100)::numeric(22,2)::text,'.',','),
        replace((net::numeric/100)::numeric(22,2)::text,'.',','),
        coalesce(replace((principal::numeric/100)::numeric(22,2)::text,'.',','),''),
        CASE WHEN NOT reversed AND NOT EXISTS(SELECT FROM cp_other_sites x WHERE x.batch=treasury_checks.batch) THEN coalesce(replace((income::numeric/100)::numeric(22,2)::text,'.',','),'') ELSE '' END,
        CASE WHEN reversed THEN 'Отмена банком' WHEN EXISTS(SELECT FROM cp_other_sites x WHERE x.batch=treasury_checks.batch) THEN 'Сверить состав сайтов' WHEN income IS NULL THEN 'Квалификация договора' WHEN cross_period THEN 'Проверить период' WHEN mixed THEN 'Смешанное поступление' ELSE 'Обычная сверка' END,
        CASE WHEN reviewed AND NOT reversed THEN 'Да' ELSE 'Нет' END)
        FROM treasury_checks ORDER BY settled,batch LIMIT 50001").fetch_all(&mut *tx).await?;
    if rows.len() > 50000 {
        return Err(bad("Превышен размер отчёта."));
    }
    let out = format!(
        "\u{feff}Дата зачисления;Реестр;Банк;Операций;Оборот;Эквайринг;Зачислено;Принципалам;Расчёт дохода УСН без НДС;Контроль;Подтверждено\r\n{}\r\n",
        rows.join("\r\n")
    );
    Ok(no_store((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=elba-review.csv",
            ),
        ],
        out,
    )))
}

pub async fn export(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
) -> Result<Response, AppError> {
    let mut tx = admin_access::management(&s, a).await?;
    let lines=sqlx::query_scalar::<_,String>("SELECT concat_ws(';',b.settled::text,l.batch,l.operation,l.sale::text,l.model,l.gross,l.acquiring,l.net,coalesce(l.income::text,'REVIEW'),coalesce(l.principal::text,'REVIEW'),CASE WHEN r.batch IS NULL THEN 'open' ELSE 'checked' END)
FROM cp_lines l JOIN cp_batches b USING(batch) LEFT JOIN cp_tax_reviews r USING(batch) ORDER BY b.settled,l.batch,l.operation LIMIT 50001").fetch_all(&mut *tx).await?;
    if lines.len() > 50000 {
        return Err(bad("Слишком много строк для одного файла."));
    }
    let out = format!(
        "\u{feff}Дата;Реестр;Транзакция;Заказ;Модель;Оплата_коп;Эквайринг_коп;Банк_коп;Расчёт_дохода_коп;Автор_коп;Сверка\r\n{}\r\n",
        lines.join("\r\n")
    );
    Ok(no_store((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=settlements.csv",
            ),
        ],
        out,
    )))
}

#[derive(Deserialize, Default)]
pub struct Simulation {
    own: Option<String>,
    reserve: Option<String>,
    rate: Option<String>,
    days: Option<u32>,
}
fn simulate(f: Simulation) -> Result<Option<(String, String)>, AppError> {
    if f.own.is_none() {
        return Ok(None);
    }
    let parse = |v: Option<String>| {
        v.as_deref()
            .and_then(nonnegative_rubles)
            .filter(|x| *x <= 100_000_000_000_000)
            .ok_or_else(|| bad("Укажите сумму в рублях с точностью до копейки."))
    };
    let own = parse(f.own)?;
    let reserve = parse(f.reserve)?;
    let rate = parse(f.rate)?;
    let days = f.days.unwrap_or(0);
    if rate > 10000 || !(1..=365).contains(&days) {
        return Err(bad("Срок от 1 до 365 дней, ставка от 0 до 100%."));
    }
    let free = (own - reserve).max(0);
    let interest = (i128::from(free) * i128::from(rate) * i128::from(days) + 1825000) / 3650000;
    Ok(Some((amount(free), amount(interest as i64))))
}

pub async fn dashboard(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    render(&s, a, lang, None).await
}
pub async fn estimate(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    headers: HeaderMap,
    Form(f): Form<Simulation>,
) -> Result<Response, AppError> {
    require_same_origin(&s, &headers)?;
    render(&s, a, lang, simulate(f)?).await
}
async fn render(
    s: &AppState,
    a: AdminSession,
    lang: String,
    simulation: Option<(String, String)>,
) -> Result<Response, AppError> {
    let mut tx = admin_access::management(s, a).await?;
    let pending=sqlx::query_as::<_,(Uuid,String,Uuid,i64,String,String,String)>("SELECT r.id,u.display_name,r.anchor_id,r.amount,r.state,r.cadence,to_char(r.requested_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM seller_pay_requests r JOIN users u ON u.id=r.seller WHERE r.state IN ('queued','review') ORDER BY r.requested_at LIMIT 100").fetch_all(&mut *tx).await?
.into_iter().map(|(id,u,o,n,t,c,d)|(id.to_string(),u,o.to_string(),amount(n),label(&t),match c.as_str(){"weekly"=>"за неделю","monthly"=>"за месяц",_=>"по заявке"},d)).collect();
    let refresh=sqlx::query_scalar::<_,String>("SELECT to_char(requested_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI:SS') FROM treasury_refresh").fetch_optional(&mut *tx).await?.unwrap_or_default();
    let statements=sqlx::query_as::<_,(String,String,i64,bool)>("SELECT DISTINCT ON (bank,source_digest) (CASE bank WHEN 'tbank' THEN 'Т-Банк' WHEN 'tochka' THEN 'Точка' WHEN 'sber' THEN 'Сбер' ELSE bank END)||' · '||left(source_digest,6),to_char(as_of AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI:SS'),closing,as_of>now()-interval '30 minutes' AND NOT EXISTS(SELECT FROM treasury_refresh WHERE requested_at>as_of) FROM payout_bank_statements WHERE beneficiary='' AND bank_api ORDER BY bank,source_digest,as_of DESC").fetch_all(&mut *tx).await?.into_iter().map(|(b,d,n,f)|(b,d,amount(n),f)).collect();
    let mut choices=Vec::new();
    let (revision,active)=selected(&mut tx).await?;
    let (health,warning)=bank_health().await;
    for r in registered() {
        if active.as_ref().is_some_and(|(b,d)|*b==r.bank && *d==r.digest) {continue}
        if sqlx::query_scalar::<_,bool>(RECENT).bind(&r.bank).bind(&r.digest).fetch_one(&mut *tx).await? {
            choices.push((format!("{}/{}",r.bank,r.digest),r.label));
        }
    }
    let (bank,source,destination)=match destination(&mut tx).await {
        Ok((_,Some(r)))=>{
            let recent=sqlx::query_scalar::<_,String>("SELECT to_char(as_of AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
                FROM payout_bank_statements WHERE bank=$1 AND source_digest=$2 AND bank_api AND beneficiary=''
                ORDER BY as_of DESC LIMIT 1").bind(&r.bank).bind(&r.digest).fetch_optional(&mut *tx).await?;
            let at=recent.map(|at|format!("Выписка от {at} МСК.")).unwrap_or_else(||"Ожидаем выписку по API.".into());
            (Some(r.bank),Some(r.digest),format!("{}. {at}",r.label))
        }
        Ok((_,None))=>(None,None,"Счёт не закреплён. Выберите его для автоподбора поступления.".into()),
        Err(_)=>(Some(String::new()),Some(String::new()),"Сверка приостановлена. Проверьте подключение счёта.".into()),
    };
    let credits=sqlx::query_as::<_,(Uuid,String,String,i64,String)>("SELECT m.id,CASE WHEN m.bank='sber' THEN 'Сбер' ELSE m.bank END,to_char(m.booked_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),m.amount,right(m.operation,10) FROM payout_bank_postings m JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api WHERE ($1::text IS NULL OR (m.bank=$2 AND m.source_digest=$1 AND st.bank=m.bank AND st.source_digest=m.source_digest AND st.beneficiary='')) AND m.beneficiary='' AND m.direction='credit' AND m.reverses IS NULL AND m.document IS NULL AND NOT EXISTS(SELECT FROM cp_batches WHERE posting=m.id) AND NOT EXISTS(SELECT FROM exchange_agent_matches WHERE posting_id=m.id) ORDER BY m.booked_at DESC LIMIT 300").bind(&source).bind(&bank).fetch_all(&mut *tx).await?.into_iter().map(|(i,b,d,n,r)|(i.to_string(),b,d,amount(n),r)).collect();
    let forecasts=sqlx::query_as::<_,(String,String,i64,i64,i64,i64,Option<i64>,Option<Uuid>,String)>(
        "WITH totals AS (SELECT payday,gateway,count(*) n,sum(gross)::bigint gross,sum(fee)::bigint fee,
        sum(net)::bigint net,CASE WHEN count(income)=count(*) THEN sum(income)::bigint END income,
        string_agg(DISTINCT site,', ' ORDER BY site) sites FROM cp_advice_lines
        GROUP BY payday,gateway ORDER BY payday DESC LIMIT 50)
        SELECT payday::text,gateway,n,gross,fee,net,income,a.id,sites FROM totals t
        LEFT JOIN LATERAL (SELECT (array_agg(c.id))[1] id FROM (SELECT m.id FROM payout_bank_postings m
          JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api AND st.bank=m.bank AND st.source_digest=m.source_digest AND st.beneficiary=''
          WHERE m.bank=$1 AND m.source_digest=$2 AND m.beneficiary='' AND m.direction='credit' AND m.currency='RUB'
          AND m.amount=t.net AND m.counterparty_inn='7710140679' AND t.gateway='tbank' AND m.document IS NULL AND m.reverses IS NULL
          AND m.booked_at>=t.payday::timestamp AT TIME ZONE 'Europe/Moscow' AND m.booked_at<(t.payday+1)::timestamp AT TIME ZONE 'Europe/Moscow'
          AND NOT EXISTS(SELECT FROM cp_batches b WHERE b.posting=m.id)
          AND NOT EXISTS(SELECT FROM exchange_agent_matches x WHERE x.posting_id=m.id)
          AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation)
          LIMIT 2) c HAVING count(*)=1) a ON true ORDER BY payday DESC")
        .bind(&bank).bind(&source).fetch_all(&mut *tx).await?.into_iter()
        .map(|(d,g,n,v,f,p,i,id,sites)|(d,g,n,amount(v),amount(f),amount(p),i.map(amount).unwrap_or_default(),id.map(|v|v.to_string()).unwrap_or_default(),sites)).collect();
    let others=sqlx::query_as::<_,(String,String,i64,i64)>("SELECT x.batch,x.site,sum(x.net)::bigint,m.amount FROM cp_other_sites x
        JOIN cp_batches b USING(batch) JOIN payout_bank_postings m ON m.id=b.posting
        GROUP BY x.batch,x.site,m.amount,b.created_at ORDER BY b.created_at DESC LIMIT 100").fetch_all(&mut *tx).await?.into_iter()
        .map(|(b,s,n,m)|(b,s,amount(n),amount(m))).collect();
    let batches=sqlx::query_as::<_,(String,String,i64,i64,i64,i64,Option<i64>,Option<i64>,bool,String)>("SELECT batch,settled::text,lines,gross,acquiring,net,income,principal,reviewed AND NOT reversed, CASE WHEN reversed THEN 'Зачисление отменено банком' WHEN EXISTS(SELECT FROM cp_other_sites x WHERE x.batch=treasury_checks.batch) THEN 'Сверьте состав сайтов и даты возвратов. Доход рассчитан по всему поступлению.' WHEN cross_period THEN 'Проверьте месяц признания дохода' WHEN mixed THEN 'Несколько моделей расчётов' ELSE '' END FROM treasury_checks ORDER BY reversed DESC,reviewed,settled DESC,batch LIMIT 100").fetch_all(&mut *tx).await?.into_iter().map(|(b,d,l,g,f,n,i,p,r,warning)|(b,d,l,amount(g),amount(f),amount(n),i.map(amount).unwrap_or_default(),p.map(amount).unwrap_or_default(),r,warning)).collect();
    let (liability,exchange,unmatched,alarms):(i64,i64,i64,i64)=sqlx::query_as("SELECT
(SELECT coalesce(sum(greatest(0,v.remaining-coalesce(t.sent,0))),0)::bigint FROM payout_sale_balances v LEFT JOIN payout_item_totals t USING(item_id)),
(SELECT coalesce(sum(coalesce(q.executor_net+q.buyer_refund,f.amount_kopecks)-coalesce((SELECT sum(l.amount) FROM exchange_agent_legs l JOIN exchange_agent_debits d ON d.leg_id=l.id WHERE l.deal_id=f.deal_id),0)),0)::bigint FROM exchange_funding f LEFT JOIN exchange_settlement_queue q USING(deal_id) WHERE f.channel='agent_transfer'),
(SELECT count(*) FROM cp_expected e WHERE NOT EXISTS(SELECT FROM cp_lines l WHERE l.operation=e.operation)),
(SELECT count(*) FROM cp_batches b JOIN payout_bank_postings m ON m.id=b.posting JOIN payout_bank_postings rev ON rev.bank=m.bank AND rev.source_digest=m.source_digest AND rev.reverses=m.operation)").fetch_one(&mut *tx).await?;
    let projects=sqlx::query_as::<_,(String,String)>("SELECT site,since::text FROM cp_owned_projects ORDER BY site").fetch_all(&mut *tx).await?;
    let mail_status=inbox::status(&mut tx).await?;
    Ok(no_store(HtmlTemplate(Treasury {
        mail_status,projects,
        lang,
        statements,
        forecasts,others,destination,revision,choices,automatic:bank.is_some(),health,warning,
        refresh,
        pending,
        batches,
        credits,
        simulation,
        liability: amount(liability),
        exchange: amount(exchange),
        unmatched,
        alarms,
    })))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_and_unique() {
        let row = "test_1,2026-12-14,17,019af100-0000-7000-8000-000000000001,payment,1000000,30000,970000";
        let csv = format!("{HEADER}\n{row}");
        assert!(parse(&csv).is_ok());
        for v in [
            format!("{csv}\n{row}"),
            csv.replace("970000", "969999"),
            csv.replace("payment,", "refund,"),
            csv.replace("test_1", "=cmd"),
            csv.replace("12-14", "13-14"),
        ] {
            assert!(parse(&v).is_err());
        }
        assert!(
            parse(&csv.replace(
                "payment,1000000,30000,970000",
                "refund,-1000000,-30000,-970000"
            ))
            .is_ok()
        );
    }
    #[test]
    fn only_own_funds() {
        let f = |v: &str| {
            simulate(Simulation {
                own: Some("10000".into()),
                reserve: Some(v.into()),
                rate: Some("14".into()),
                days: Some(365),
            })
            .unwrap()
            .unwrap()
        };
        assert_eq!(f("1000").1, amount(126000));
        assert_eq!(f("20000").0, amount(0));
    }
}

#[cfg(test)]
mod reimbursement_tests {
    use super::*;
    #[test]
    fn only_pinned_account_matches() {
        let number = (0..10).map(|d|format!("40702810{d}00000000001"))
            .find(|n| payout_treasury::account_digest("044030653",n).is_ok()).unwrap();
        let digest = payout_treasury::account_digest("044030653",&number).unwrap();
        let accounts = format!("invalid,044030653:{number}");
        assert_eq!(match_sber(&accounts,&digest).unwrap().1,"0001");
        assert!(match_sber(&accounts,"").is_err());
        assert!(match_sber("044030653:wrong",&digest).is_err());
        assert!(match_sber(&accounts,&"0".repeat(64)).is_err());
    }
}

// Vendor exports may include personal data. Store only settlement facts.
pub async fn receive_reports(State(s):State<AppState>,Extension(a):Extension<AdminSession>,
    headers:HeaderMap,mut data:Multipart)->Result<Redirect,AppError>{
    require_same_origin(&s,&headers)?;
    let err=||bad("Проверьте CSV из строки «Возмещения». Неизвестный формат или расхождение с ранее загруженной операцией.");
    let mut files=0;
    let mut rows=Vec::new();
    while let Some(field)=data.next_field().await.map_err(|_|err())?{
        files+=1;
        if field.name()!=Some("reports") || files>31 {return Err(err())}
        let content=field.bytes().await.map_err(|_|err())?;
        let (_,day,local,foreign)=super::cp_credits::report(std::str::from_utf8(&content).map_err(|_|err())?).ok_or_else(err)?;
        for v in local.as_array().ok_or_else(err)?.iter().chain(foreign.as_array().ok_or_else(err)?) {
            if rows.len()>=10000 {return Err(err())}
            let mut row=v.clone();
            row["day"]=serde_json::json!(day);
            rows.push(row);
        }
    }
    if rows.is_empty(){return Err(err())}
    let mut tx=admin_access::management(&s,a).await?;
    store_reports(&mut tx, rows).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/treasury#cp-reimbursements"))
}

async fn store_reports(tx:&mut sqlx::Transaction<'_,sqlx::Postgres>, rows:Vec<serde_json::Value>) -> Result<(),AppError>{
    let err=||bad("Данные реестра расходятся с операциями или уже загруженными сведениями.");
    let count=rows.len() as i64;
    let rows=serde_json::Value::Array(rows);
    sqlx::query("INSERT INTO cp_site_evidence(operation,payday,gateway,site,gross,fee,net)
        SELECT x.op,x.day::date,x.gateway,x.site,x.gross,x.fee,x.net FROM jsonb_to_recordset($1)
        x(op text,day text,gateway text,site text,gross bigint,fee bigint,net bigint)
        WHERE x.site IS NOT NULL AND NOT EXISTS(SELECT FROM cp_expected e WHERE e.operation=x.op)
        ON CONFLICT DO NOTHING").bind(&rows).execute(&mut **tx).await?;
    let verified=sqlx::query_scalar::<_,i64>("SELECT count(DISTINCT x.op) FROM jsonb_to_recordset($1)
        x(op text,day text,gateway text,site text,sale uuid,gross bigint,fee bigint,net bigint)
        WHERE (x.site IS NOT NULL AND EXISTS (SELECT FROM cp_site_evidence e WHERE e.operation=x.op
          AND (e.payday,e.gateway,e.site,e.gross,e.fee,e.net)=(x.day::date,x.gateway,x.site,x.gross,x.fee,x.net)))
        OR (x.sale IS NOT NULL AND EXISTS(SELECT FROM cp_credit_evidence e WHERE e.operation=x.op AND e.sale=x.sale
          AND (e.payday,e.gateway,e.gross,e.fee,e.net)=(x.day::date,x.gateway,x.gross,x.fee,x.net)))")
        .bind(&rows).fetch_one(&mut **tx).await?;
    if verified!=count{return Err(err())}
    Ok(())
}

#[derive(serde::Deserialize)]
pub struct OwnProject {site:String, own:String}
pub async fn enroll_project(State(s):State<AppState>,Extension(a):Extension<AdminSession>,
    headers:HeaderMap,Form(f):Form<OwnProject>) -> Result<Redirect,AppError> {
    require_same_origin(&s,&headers)?;
    super::payouts::owner(a)?;
    let mut tx=admin_access::management(&s,a).await?;
    super::payouts::strong(&mut tx,a).await?;
    let site=f.site.trim().to_lowercase();
    if f.own!="yes" || !(2..=120).contains(&site.chars().count()) || site.contains("miropencart") || site.contains("миропенкарт") || site.chars().any(|c|!c.is_alphanumeric() && !" ._-".contains(c)){
        return Err(bad("Проверьте название проекта. Разрешены только собственные продажи."));
    }
    let changed=sqlx::query("INSERT INTO cp_owned_projects(site,actor) SELECT $1,$2 WHERE NOT cp_own_site($1) ON CONFLICT DO NOTHING")
        .bind(site).bind(a.user_id).execute(&mut *tx).await?;
    if changed.rows_affected()!=1{return Err(bad("Этот проект уже подключён."));}
    tx.commit().await?;
    Ok(Redirect::to("/admin/treasury#cp-reimbursements"))
}
