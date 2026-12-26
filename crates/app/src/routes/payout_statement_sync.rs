use super::{
    admin_access::OWNER,
    payout_statements::{Movement, Statement, save},
    payout_treasury::account_digest,
};
use crate::{
    services::signature_crypto::{secret_file, sha256},
    state::AppState,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use time::{
    Date, Duration as Days, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339,
};
use uuid::Uuid;

const TOCHKA: &str = "https://enter.tochka.com/uapi/open-banking/v1.0";
const TBANK: &str = "https://business.tbank.ru/openapi/api/v1/statement";

struct Account<'a> {
    bank: &'static str,
    number: &'a str,
    bik: &'a str,
    digest: String,
}

fn money(v: &Value) -> Result<i64> {
    let n = v
        .as_str()
        .map(str::to_owned)
        .or_else(|| v.as_number().map(ToString::to_string))
        .context("missing amount")?;
    let (rubles, fraction) = n.split_once('.').unwrap_or((&n, ""));
    ensure!(
        !rubles.is_empty()
            && rubles.bytes().all(|c| c.is_ascii_digit())
            && fraction.len() <= 2
            && fraction.bytes().all(|c| c.is_ascii_digit()),
        "invalid amount"
    );
    let minor = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i64>()? * 10,
        _ => fraction.parse()?,
    };
    rubles
        .parse::<i64>()?
        .checked_mul(100)
        .and_then(|v| v.checked_add(minor))
        .context("amount overflow")
}

fn string<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .context("missing statement field")
}

fn purpose_id(purpose: &str, direction: &str) -> Option<Uuid> {
    let mut found = None;
    for (marker, length, side) in [
        ("Распоряжение ", 36, "debit"),
        ("Возврат по заказу ", 36, "debit"),
        ("MO-OUT-", 36, "debit"),
        ("Заказ ", 36, "credit"),
        ("MO-BILL-", 32, "credit"),
        ("MO-EX-", 36, "credit"),
    ] {
        for (start, _) in purpose.match_indices(marker) {
            let tail = &purpose[start + marker.len()..];
            if found.is_some()
                || direction != side
                || purpose[..start].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                || tail
                    .get(length..)?
                    .starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-')
            {
                return None;
            }
            found = Some(Uuid::parse_str(tail.get(..length)?).ok()?);
        }
    }
    found
}

fn counterpart(bik: Option<&str>, number: Option<&str>) -> (String, String) {
    match (bik, number) {
        (Some(bik), Some(number)) if account_digest(bik, number).is_ok() => {
            (bik.to_owned(), number.to_owned())
        }
        _ => (String::new(), String::new()),
    }
}

fn check_balance(opening: i64, closing: i64, movements: &[Movement]) -> Result<()> {
    let computed = movements
        .iter()
        .fold(i128::from(opening), |balance, movement| {
            let amount = i128::from(movement.amount_kopecks);
            if movement.direction == "credit" {
                balance + amount
            } else {
                balance - amount
            }
        });
    ensure!(
        computed == i128::from(closing),
        "statement balance mismatch"
    );
    Ok(())
}

fn direction(value: &str) -> Result<&'static str> {
    match value {
        "Credit" => Ok("credit"),
        "Debit" => Ok("debit"),
        _ => anyhow::bail!("unexpected direction"),
    }
}

fn moscow() -> UtcOffset {
    UtcOffset::from_hms(3, 0, 0).expect("constant UTC offset")
}

fn checked_inn(value: &str) -> Option<String> {
    crate::services::commission::validate_inn_checksum(value)
        .ok()
        .map(|()| value.to_owned())
}

fn tbank_movement(operation: &Value) -> Result<Option<Movement>> {
    if operation["operationStatus"] == "Authorization" {
        return Ok(None);
    }
    ensure!(
        operation["operationStatus"] == "Transaction",
        "missing operation status"
    );
    let direction = direction(string(operation, "typeOfOperation")?)?;
    let counterparty = &operation["counterParty"];
    let side = &operation[if direction == "debit" {
        "receiver"
    } else {
        "payer"
    }];
    let (counterparty_bik, counterparty_account) = counterpart(
        counterparty["bankBic"].as_str().or(side["bicRu"].as_str()),
        counterparty["account"]
            .as_str()
            .or(counterparty["accountNumber"].as_str())
            .or(side["acct"].as_str()),
    );
    let id = Uuid::parse_str(string(operation, "operationId")?)?;
    Ok(Some(Movement {
        operation: id.to_string(),
        direction: direction.into(),
        booked_at: string(operation, "operationDate")?.into(),
        amount_kopecks: money(&operation["accountAmount"])?,
        counterparty_bik,
        counterparty_account,
        counterparty_inn: counterparty["inn"]
            .as_str()
            .or(side["inn"].as_str())
            .and_then(checked_inn),
        invoice: operation["payPurpose"].as_str().and_then(crate::services::commerce_plus::extract_invoice_number),
        document: purpose_id(
            operation["payPurpose"].as_str().unwrap_or_default(),
            direction,
        ),
        reverses: None,
        beneficiary: String::new(),
    }))
}

fn tochka_movement(transaction: &Value, day: Date) -> Result<Option<Movement>> {
    if transaction["status"] == "Pending" {
        return Ok(None);
    }
    ensure!(
        transaction["status"] == "Booked" && transaction["Amount"]["currency"] == "RUB",
        "invalid posted transaction"
    );
    let direction = direction(string(transaction, "creditDebitIndicator")?)?;
    let date = string(transaction, "documentProcessDate")?;
    ensure!(date == day.to_string(), "unexpected transaction day");
    let (agent, account) = if direction == "debit" {
        ("CreditorAgent", "CreditorAccount")
    } else {
        ("DebtorAgent", "DebtorAccount")
    };
    let (counterparty_bik, counterparty_account) = counterpart(
        transaction[agent]["identification"].as_str(),
        transaction[account]["identification"].as_str(),
    );
    Ok(Some(Movement {
        operation: string(transaction, "transactionId")?.to_owned(),
        direction: direction.into(),
        booked_at: day.midnight().assume_offset(moscow()).format(&Rfc3339)?,
        amount_kopecks: money(&transaction["Amount"]["amount"])?,
        counterparty_bik,
        counterparty_account,
        counterparty_inn: transaction[if direction == "debit" {
            "CreditorParty"
        } else {
            "DebtorParty"
        }]["inn"]
            .as_str()
            .and_then(checked_inn),
        invoice: transaction["description"].as_str().and_then(crate::services::commerce_plus::extract_invoice_number),
        document: purpose_id(
            transaction["description"].as_str().unwrap_or_default(),
            direction,
        ),
        reverses: None,
        beneficiary: String::new(),
    }))
}

async fn response(request: reqwest::RequestBuilder) -> Result<Value> {
    body(request.send().await?).await
}

async fn body(response: reqwest::Response) -> Result<Value> {
    let mut response = response.error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 16 * 1024 * 1024,
            "statement response too large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&body)?)
}

// SberBusiness API v2. Never follow links provided by the response with credentials.
fn sber_amount(item: &Value) -> Result<i64> {
    ensure!(
        matches!(item["currencyName"].as_str(), Some("RUB" | "RUR")),
        "Unexpected currency"
    );
    money(&item["amount"])
}

fn sber_movement(item: &Value, account: &Account<'_>, day: Date) -> Result<Movement> {
    let direction = match string(item, "direction")? {
        "CREDIT" => "credit",
        "DEBIT" => "debit",
        _ => anyhow::bail!("Invalid direction"),
    };
    let at = string(item, "operationDate")?;
    let booked = OffsetDateTime::parse(at, &Rfc3339)
        .or_else(|_| OffsetDateTime::parse(&format!("{at}+03:00"), &Rfc3339))?;
    ensure!(
        booked.to_offset(moscow()).date() == day,
        "Unexpected bank day"
    );
    let (own, other) = if direction == "credit" {
        ("payee", "payer")
    } else {
        ("payer", "payee")
    };
    let transfer = &item["rurTransfer"];
    if let Some(number) = transfer[format!("{own}Account")].as_str() {
        ensure!(number == account.number, "Account mismatch");
    }
    let (counterparty_bik, counterparty_account) = counterpart(
        transfer[format!("{other}BankBic")].as_str(),
        transfer[format!("{other}Account")].as_str(),
    );
    let id = item["uuid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| item["operationId"].as_str())
        .context("Missing operation ID")?;
    ensure!(
        id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
        "Invalid operation ID"
    );
    Ok(Movement {
        operation: id.to_owned(),
        direction: direction.into(),
        booked_at: booked.format(&Rfc3339)?,
        amount_kopecks: sber_amount(&item["amount"])?,
        counterparty_bik,
        counterparty_account,
        counterparty_inn: transfer[format!("{other}Inn")]
            .as_str()
            .and_then(checked_inn),
        invoice: item["paymentPurpose"].as_str().and_then(crate::services::commerce_plus::extract_invoice_number),
        document: purpose_id(
            item["paymentPurpose"].as_str().unwrap_or_default(),
            direction,
        ),
        reverses: None,
        beneficiary: String::new(),
    })
}

fn verify_sber(summary: &Value, items: &[Movement]) -> Result<i64> {
    for (side, count, total) in [
        ("credit", "creditTransactionsNumber", "creditTurnover"),
        ("debit", "debitTransactionsNumber", "debitTurnover"),
    ] {
        let selected = items.iter().filter(|m| m.direction == side);
        ensure!(
            Some(selected.clone().count() as u64) == summary[count].as_u64(),
            "Incomplete statement"
        );
        ensure!(
            selected.map(|m| i128::from(m.amount_kopecks)).sum::<i128>()
                == i128::from(sber_amount(&summary[total])?),
            "Turnover mismatch"
        );
    }
    let closing = sber_amount(&summary["closingBalance"])?;
    check_balance(sber_amount(&summary["openingBalance"])?, closing, items)?;
    Ok(closing)
}

async fn sber(
    http: &reqwest::Client,
    account: &Account<'_>,
    token: &str,
    day: Date,
) -> Result<(i64, Vec<Movement>)> {
    let date = day.to_string();
    let get = |method: &str| {
        http.get(format!(
            "https://fintech.sberbank.ru:9443/fintech/api/v2/statement/{method}"
        ))
        .header("Authorization", token)
        .header("Accept", "application/json")
        .query(&[
            ("accountNumber", account.number),
            ("statementDate", date.as_str()),
        ])
    };
    let summary = response(get("summary")).await?;
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    if summary["creditTransactionsNumber"] == 0 && summary["debitTransactionsNumber"] == 0 {
        return Ok((verify_sber(&summary, &items)?, items));
    }
    for page in 1..=100 {
        let data = response(get("transactions").query(&[("page", page)])).await?;
        for item in data["transactions"]
            .as_array()
            .context("Missing transactions")?
        {
            let m = sber_movement(item, account, day)?;
            ensure!(
                seen.insert(m.operation.clone()) && items.len() < 5000,
                "Repeated or oversized statement"
            );
            items.push(m);
        }
        if !data["_links"]
            .as_array()
            .is_some_and(|links| links.iter().any(|link| link["rel"] == "next"))
        {
            return Ok((verify_sber(&summary, &items)?, items));
        }
    }
    anyhow::bail!("Too many pages")
}

async fn tbank(
    http: &reqwest::Client,
    account: &Account<'_>,
    token: &str,
    day: Date,
) -> Result<(i64, Vec<Movement>)> {
    let from = day
        .midnight()
        .assume_offset(moscow())
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)?;
    let to = day
        .next_day()
        .context("next business day")?
        .midnight()
        .assume_offset(moscow())
        .to_offset(UtcOffset::UTC)
        .min(OffsetDateTime::now_utc())
        .format(&Rfc3339)?;
    let mut cursors = BTreeSet::new();
    let mut cursor = String::new();
    let mut movements = Vec::new();
    let mut balances = None;
    for _ in 0..50 {
        let request = http.get(TBANK).bearer_auth(token).query(&[
            ("accountNumber", account.number),
            ("from", &from),
            ("to", &to),
            ("operationStatus", "Transaction"),
            ("limit", "500"),
            (
                "withBalances",
                if cursor.is_empty() { "true" } else { "false" },
            ),
        ]);
        let data = response(if cursor.is_empty() {
            request
        } else {
            request.query(&[("cursor", &cursor)])
        })
        .await?;
        if balances.is_none() {
            balances = Some((
                money(&data["balances"]["balanceBegin"])?,
                money(&data["balances"]["balanceEnd"])?,
            ));
        }
        for item in data["operations"]
            .as_array()
            .context("missing operations")?
        {
            if let Some(movement) = tbank_movement(item)? {
                let booked = OffsetDateTime::parse(&movement.booked_at, &Rfc3339)?;
                ensure!(
                    booked.to_offset(moscow()).date() == day,
                    "unexpected transaction day"
                );
                movements.push(movement);
            }
        }
        ensure!(movements.len() <= 5000, "too many operations");
        let Some(next) = data["nextCursor"].as_str().filter(|v| !v.is_empty()) else {
            let (opening, closing) = balances.context("missing balance")?;
            check_balance(opening, closing, &movements)?;
            return Ok((closing, movements));
        };
        ensure!(
            next.len() <= 100 && cursors.insert(next.to_owned()),
            "repeated cursor"
        );
        cursor = next.into();
    }
    anyhow::bail!("statement pagination limit")
}

async fn tochka(
    s: &AppState,
    http: &reqwest::Client,
    account: &Account<'_>,
    token: &str,
    date: Date,
    reference: Option<String>,
) -> Result<Option<(i64, Vec<Movement>)>> {
    let account_id = format!("{}/{}", account.number, account.bik);
    let day = date.to_string();
    let reference = match reference {
        Some(reference) => reference,
        None => {
            let init = response(http.post(format!("{TOCHKA}/statements")).bearer_auth(token)
                .json(&json!({"Data":{"Statement":{"accountId":account_id,"startDateTime":day,"endDateTime":day}}}))).await?;
            let entry = &init["Data"]["Statement"];
            ensure!(
                entry["accountId"] == account_id
                    && entry["startDateTime"] == day
                    && entry["endDateTime"] == day,
                "statement request mismatch"
            );
            let id = string(entry, "statementId")?;
            ensure!(
                id.len() <= 40 && id.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'-'),
                "unexpected statement ID"
            );
            sqlx::query("UPDATE payout_statement_sync SET statement_ref=$3,started_at=checked_at WHERE bank='tochka' AND account_digest=$1 AND business_day=$2::text::date")
                .bind(&account.digest).bind(date.to_string()).bind(id).execute(&s.db).await?;
            id.to_owned()
        }
    };
    let reply = http
        .get(format!(
            "{TOCHKA}/accounts/{account_id}/statements/{reference}"
        ))
        .bearer_auth(token)
        .send()
        .await?;
    if reply.status() == reqwest::StatusCode::NOT_FOUND {
        sqlx::query("UPDATE payout_statement_sync SET statement_ref=NULL WHERE bank='tochka' AND account_digest=$1 AND business_day=$2::text::date")
            .bind(&account.digest).bind(date.to_string()).execute(&s.db).await?;
        return Ok(None);
    }
    let data = body(reply).await?;
    let statements = data["Data"]["Statement"]
        .as_array()
        .context("missing statement")?;
    ensure!(
        statements.len() == 1 && data["Meta"]["totalPages"].as_u64().unwrap_or(1) == 1,
        "incomplete statement"
    );
    let entry = &statements[0];
    ensure!(
        entry["accountId"] == account_id
            && entry["statementId"] == reference
            && entry["startDateTime"] == day
            && entry["endDateTime"] == day,
        "statement mismatch"
    );
    match string(entry, "status")? {
        "Created" | "Processing" => return Ok(None),
        "Ready" => (),
        _ => {
            sqlx::query("UPDATE payout_statement_sync SET statement_ref=NULL WHERE bank='tochka' AND account_digest=$1 AND business_day=$2::text::date")
                .bind(&account.digest).bind(date.to_string()).execute(&s.db).await?;
            anyhow::bail!("bank did not prepare statement");
        }
    }
    let transactions = entry["Transaction"]
        .as_array()
        .context("missing transactions")?;
    ensure!(transactions.len() <= 5000, "too many operations");
    let mut movements = Vec::with_capacity(transactions.len());
    for item in transactions {
        if let Some(movement) = tochka_movement(item, date)? {
            movements.push(movement);
        }
    }
    let closing = money(&entry["endDateBalance"])?;
    check_balance(money(&entry["startDateBalance"])?, closing, &movements)?;
    Ok(Some((closing, movements)))
}

async fn synchronize(
    s: &AppState,
    http: &reqwest::Client,
    account: &Account<'_>,
    token: &str,
) -> Result<bool> {
    let today = OffsetDateTime::now_utc().to_offset(moscow()).date();
    let yesterday = today
        .previous_day()
        .context("cannot determine business day")?;
    let next: Option<String> = sqlx::query_scalar("SELECT coalesce((max(business_day) FILTER (WHERE status='done'))+1,min(business_day))::text
        FROM payout_statement_sync WHERE bank=$1 AND account_digest=$2")
        .bind(account.bank).bind(&account.digest).fetch_one(&s.db).await?;
    let day = next
        .map(|date| {
            Date::parse(
                &date,
                time::macros::format_description!("[year]-[month]-[day]"),
            )
        })
        .transpose()?
        .unwrap_or(yesterday);
    let live = day == today;
    let (pinned_bank,pinned) = match super::finance::selected(&mut *s.db.acquire().await?).await {
        Ok((_,Some((bank,digest)))) => (Some(bank),Some(digest)),
        Ok((_,None)) => (None,None),
        Err(_) => (None,Some(String::new())), // Disable the accelerated path on configuration errors.
    };
    if day>today || (live && !sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT FROM payout_bank_statements s WHERE s.bank=$1 AND s.source_digest=$2
          AND s.bank_api AND s.beneficiary='' AND s.as_of>=now()-interval '30 minutes')
          OR EXISTS(SELECT FROM payout_statement_sync active WHERE active.bank=$1 AND active.account_digest=$2 AND active.intraday AND active.statement_ref IS NOT NULL)
          OR EXISTS(SELECT FROM treasury_refresh t WHERE requested_at>now()-interval '30 minutes'
          AND NOT EXISTS(SELECT FROM payout_bank_statements s WHERE s.bank=$1 AND s.source_digest=$2 AND s.bank_api AND s.beneficiary='' AND s.as_of>=t.requested_at))
          OR EXISTS(SELECT FROM exchange_agent_invoices i JOIN exchange_deals d ON d.id=i.deal_id
          LEFT JOIN exchange_settlement_queue q USING(deal_id)
          WHERE i.bank=$1 AND i.account_digest=$2 AND (d.status='awaiting_funding' OR q.state='submitted'))
          OR EXISTS(SELECT FROM payout_instruction_status WHERE bank=$1 AND source_digest=$2 AND state IN ('submitted','unknown','processing'))
          OR EXISTS(SELECT FROM settlement_bindings b JOIN settlement_profiles p USING(revision)
          JOIN orders o ON o.id=b.entity JOIN cloudpayments_orders c ON c.order_id=o.id
          WHERE b.scope='market' AND NOT c.is_test AND o.paid_at>now()-interval '7 days'
          AND (($3::text IS NOT NULL AND $1=$4 AND $2=$3) OR ($3 IS NULL AND b.bank=$1 AND encode(sha256(convert_to('bank-account-v1/'||(p.accounts->b.bank->>'bik')||'/'||(p.accounts->b.bank->>'account'),'UTF8')),'hex')=$2))
          AND NOT EXISTS(SELECT FROM cp_lines l WHERE l.sale=o.id AND l.gross>0))")
          .bind(account.bank).bind(&account.digest).bind(pinned).bind(pinned_bank).fetch_one(&s.db).await?) {
        return Ok(false);
    }
    let claimed: Option<(Option<String>,)> = sqlx::query_as(
        "INSERT INTO payout_statement_sync(bank,account_digest,business_day,status,next_attempt,intraday)
         VALUES($1,$2,$3::text::date,'running',now()+interval '10 minutes',$4)
         ON CONFLICT(bank,account_digest,business_day) DO UPDATE SET status='running',
         statement_ref=CASE WHEN payout_statement_sync.intraday=excluded.intraday THEN payout_statement_sync.statement_ref END,
         intraday=excluded.intraday,checked_at=now(),next_attempt=excluded.next_attempt
         WHERE payout_statement_sync.status<>'done' AND payout_statement_sync.next_attempt<=now() RETURNING statement_ref",
    ).bind(account.bank).bind(&account.digest).bind(day.to_string()).bind(live).fetch_optional(&s.db).await?;
    let Some((reference,)) = claimed else {
        return Ok(false);
    };
    let mut until = (day
        .next_day()
        .context("next business day")?
        .midnight()
        .assume_offset(moscow())
        - Days::milliseconds(1))
    .min(OffsetDateTime::now_utc());
    // A report generated asynchronously cannot be fresher than its request.
    if live && reference.is_some() {
        let start:Option<i64>=sqlx::query_scalar("SELECT floor(extract(epoch from started_at))::bigint FROM payout_statement_sync WHERE bank=$1 AND account_digest=$2 AND business_day=$3::text::date")
            .bind(account.bank).bind(&account.digest).bind(day.to_string()).fetch_one(&s.db).await?;
        until=until.min(start.map(OffsetDateTime::from_unix_timestamp).transpose()?.unwrap_or(day.midnight().assume_offset(moscow())));
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let fetched = if account.bank=="tbank" { Some(tbank(http,account,token,day).await?) }
            else if account.bank=="sber" { Some(sber(http,account,token,day).await?) } else { tochka(s,http,account,token,day,reference).await? };
        let Some((closing,movements)) = fetched else { return Ok(false) };
        let reference=if live {
            format!("live-{day}-{}-{}",until.unix_timestamp(),sha256(&serde_json::to_vec(&(closing,&movements))?))
        }else{format!("api-{day}")};
        let doc = Statement {
            bank: account.bank.into(), bik: account.bik.into(), account:account.number.into(),currency:"RUB".into(),
            reference,beneficiary:String::new(),as_of:until.format(&Rfc3339)?,closing_kopecks:closing,movements,
        };
        let b2b_credits: Vec<_> = doc.movements.iter()
            .filter(|m| m.direction == "credit" && m.amount_kopecks > 0 && m.document.is_none() && m.reverses.is_none())
            .filter_map(|m| Some((m.counterparty_inn.clone()?, m.amount_kopecks, m.operation.clone(), m.invoice.clone()?)))
            .collect();
        let digest = sha256(&serde_json::to_vec(&doc)?);
        let mut tx = s.db.begin().await?;
        if !live || !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM payout_bank_statements WHERE bank=$1 AND source_digest=$2 AND reference=$3 AND bank_api)")
            .bind(account.bank).bind(&account.digest).bind(&doc.reference).fetch_one(&mut *tx).await? {
            save(&mut tx, OWNER, doc, digest, true).await?;
        }
        sqlx::query("UPDATE payout_statement_sync SET status=CASE WHEN intraday THEN 'pending' ELSE 'done' END,
            statement_ref=NULL,next_attempt=now()+interval '4 minutes',detail='',checked_at=now() WHERE bank=$1 AND account_digest=$2 AND business_day=$3::text::date")
            .bind(account.bank).bind(&account.digest).bind(day.to_string()).execute(&mut *tx).await?;
        tx.commit().await?;
        for (inn, amount, reference, invoice) in b2b_credits {
            if crate::services::commerce_plus::auto_match_bank_payment(
                &s.db, &inn, amount, &invoice, account.bank, &reference,
            ).await.is_err() {
                tracing::warn!("B2B statement match requires review");
            }
        }
        Ok::<bool,anyhow::Error>(true)
    }).await;
    let (status, detail) = match result {
        Ok(Ok(true)) => return Ok(!live),
        Ok(Ok(false)) => ("pending", "Банк формирует выписку."),
        Ok(Err(_)) | Err(_) => (
            "failed",
            "Ответ банка или сверка не прошли проверку. Проверьте права ключа, период и импортированные движения.",
        ),
    };
    sqlx::query("UPDATE payout_statement_sync SET status=$4,detail=$5,checked_at=now(),next_attempt=now()+interval '5 minutes'
        WHERE bank=$1 AND account_digest=$2 AND business_day=$3::text::date")
        .bind(account.bank).bind(&account.digest).bind(day.to_string()).bind(status).bind(detail).execute(&s.db).await?;
    Ok(false)
}

pub async fn worker(s: AppState) {
    loop {
        for (bank, key, accounts) in [
            (
                "sber",
                "PAYOUT_SBER_STATEMENT_TOKEN_FILE",
                "PAYOUT_SBER_STATEMENT_ACCOUNTS",
            ),
            (
                "tochka",
                "PAYOUT_TOCHKA_STATEMENT_TOKEN_FILE",
                "PAYOUT_TOCHKA_STATEMENT_ACCOUNTS",
            ),
            (
                "tbank",
                "PAYOUT_TBANK_STATEMENT_TOKEN_FILE",
                "PAYOUT_TBANK_STATEMENT_ACCOUNTS",
            ),
        ] {
            let Some(file) = secret_file(key) else {
                continue;
            };
            let Ok(token) = tokio::fs::read_to_string(file).await else {
                continue;
            };
            let accounts = std::env::var(accounts).unwrap_or_default();
            if token.trim().is_empty() {
                continue;
            }
            let Ok(http) = crate::services::payout_bank::bank_http(bank).await else {
                tracing::warn!(bank, "Invalid statement TLS configuration");
                continue;
            };
            for item in accounts.split(',').map(str::trim).take(16) {
                let Some((bik, number)) = item.split_once(':') else {
                    continue;
                };
                let Ok(digest) = account_digest(bik, number) else {
                    continue;
                };
                let account = Account {
                    bank,
                    bik,
                    number,
                    digest,
                };
                // On first use, fetch today's balance immediately after yesterday's
                // final statement. Never loop on a failed or asynchronous request.
                for _ in 0..if bank == "sber" { 2 } else { 1 } {
                    match synchronize(&s, &http, &account, token.trim()).await {
                        Ok(true) => continue,
                        Ok(false) => break,
                        Err(_) => {
                            tracing::warn!(bank, "Statement sync state could not be saved");
                            break;
                        }
                    }
                }
                // Independent transaction: retry reconciliation even after a worker crash.
                match sqlx::query_scalar::<_, i32>("SELECT reconcile_agent_bank($1,$2,$3)")
                    .bind(bank)
                    .bind(&account.digest)
                    .bind(OWNER)
                    .fetch_one(&s.db)
                    .await
                {
                    Ok(n) if n > 0 => {
                        s.cache.bump_exchange();
                    }
                    Err(_) => tracing::warn!(bank, "Agent reconciliation failed"),
                    _ => {}
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sber_credit_full_reconciliation() {
        let day = Date::from_calendar_date(2026, time::Month::December, 14).unwrap();
        let account = Account {
            bank: "sber",
            bik: "044030653",
            number: "40702810000000000000",
            digest: String::new(),
        };
        let id = Uuid::now_v7();
        let mut item = json!({"operationDate":"2026-12-14T11:33:21","operationId":"444","direction":"CREDIT","amount":{"currencyName":"RUB","amount":11.42},"paymentPurpose":format!("MO-EX-{id}"),"rurTransfer":{"payeeAccount":account.number,"payerInn":"7707083893","payerAccount":"40702810000000000001","payerBankBic":"044525225"}});
        let m = sber_movement(&item, &account, day).unwrap();
        assert_eq!(m.document, Some(id));
        assert_eq!(m.counterparty_inn.as_deref(), Some("7707083893"));
        let summary = json!({"openingBalance":{"currencyName":"RUB","amount":10},"closingBalance":{"currencyName":"RUB","amount":21.42},"creditTransactionsNumber":1,"debitTransactionsNumber":0,"creditTurnover":item["amount"],"debitTurnover":{"amount":0,"currencyName":"RUB"}});
        assert!(verify_sber(&summary, &[]).is_err());
        assert_eq!(verify_sber(&summary, &[m]).unwrap(), 2142);
        item["rurTransfer"]["payeeAccount"] = json!("wrong");
        assert!(sber_movement(&item, &account, day).is_err());
        item["rurTransfer"]["payeeAccount"] = json!(account.number);
        item["amount"]["currencyName"] = json!("USD");
        assert!(sber_movement(&item, &account, day).is_err());
    }
    #[test]
    fn unambiguous_bank_markers() {
        let id = Uuid::now_v7();
        for (marker, side) in [("MO-EX-", "credit"), ("MO-OUT-", "debit")] {
            let note = format!("Договор {marker}{id}. Без НДС");
            assert_eq!(purpose_id(&note, side), Some(id));
            for bad in [
                format!("{note} {note}"),
                format!("X{marker}{id}"),
                format!("{marker}{id}a"),
                format!("{note} Заказ {id}"),
            ] {
                assert!(purpose_id(&bad, side).is_none());
            }
        }
        assert!(purpose_id(&format!("MO-EX-{id}"), "debit").is_none());
    }
    #[test]
    fn amounts_and_draft_movements() {
        assert_eq!(money(&json!("1000.20")).unwrap(), 100020);
        assert!(money(&json!("1.001")).is_err());
        assert!(money(&json!("-1.00")).is_err());
        assert!(
            tbank_movement(&json!({"operationStatus":"Authorization"}))
                .unwrap()
                .is_none()
        );
        let day = Date::from_calendar_date(2026, time::Month::December, 9).unwrap();
        assert!(
            tochka_movement(&json!({"status":"Pending"}), day)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn normalize_booked_bank_transactions_and_check_daily_balance() {
        let payment = "019af100-0000-7000-8000-000000000221";
        let day = Date::from_calendar_date(2026, time::Month::December, 9).unwrap();
        let debit = tbank_movement(&json!({
            "operationStatus":"Transaction","operationId":payment,"typeOfOperation":"Debit",
            "operationDate":"2026-12-09T14:12:07Z","accountAmount":25.10,
            "payPurpose":format!("Перечисление по отчету агента. Распоряжение {payment}"),
            "receiver":{"acct":"40702810000000000000","bicRu":"044525225"}
        }))
        .unwrap()
        .unwrap();
        let credit = tochka_movement(&json!({
            "status":"Booked","transactionId":"sample-credit","creditDebitIndicator":"Credit","documentProcessDate":"2026-12-09",
            "Amount":{"amount":"100.40","currency":"RUB"},
            "DebtorAccount":{"identification":"40702810000000000000"},"DebtorAgent":{"identification":"044525225"}
        }),day).unwrap().unwrap();
        assert_eq!(debit.amount_kopecks, 2510);
        assert_eq!(credit.amount_kopecks, 10040);
        assert_eq!(debit.document.unwrap().to_string(), payment);
        let movements = [debit, credit];
        assert!(check_balance(10000, 17530, &movements).is_ok());
        assert!(check_balance(10000, 17529, &movements).is_err());
    }
}
