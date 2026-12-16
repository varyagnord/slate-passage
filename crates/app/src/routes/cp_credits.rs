// Do not persist the provider response. It may contain card and customer data.
use super::{
    cloud_checkout,
    cloud_refunds::{money, provider_call, transaction_value},
    seller_products,
};
use crate::{error::AppError, state::AppState};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use time::{Date, Duration, PrimitiveDateTime, macros::format_description};
use uuid::Uuid;

fn api_row(
    m: &Value,
    op: &str,
    sale: Uuid,
    gross: i64,
    original: &str,
) -> Option<(String, String, i64, i64)> {
    if m["Status"] != "Completed"
        || m["Currency"] != "RUB"
        || m["TestMode"] != false
        || m["Type"] != if gross > 0 { 0 } else { 1 }
        || transaction_value(&m["TransactionId"])?.as_str() != op
        || m["InvoiceId"] != sale.to_string()
        || money(&m["Amount"])? != gross.checked_abs()?
        || (gross < 0 && transaction_value(&m["OriginalTransactionId"])?.as_str() != original)
    {
        return None;
    }
    let stamp = PrimitiveDateTime::parse(
        m["PayoutDateIso"].as_str()?,
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]"),
    )
    .ok()?;
    let date = stamp.checked_add(Duration::hours(3))?.date().to_string();
    let gateway = m["GatewayName"].as_str()?;
    if gateway.is_empty()
        || gateway.len() > 64
        || !gateway
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
    {
        return None;
    }
    let fee = money(&m["TotalFee"])?;
    let raw = m["PayoutAmount"].to_string();
    let net = signed(&raw)?;
    if gross - fee != net {
        return None;
    }
    Some((date, gateway.to_ascii_lowercase(), fee, net))
}

pub(super) async fn collect(s: &AppState) -> Result<(), AppError> {
    if s.config.cloudpayments_mode != "live" || !cloud_checkout::available(s) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO cp_credit_evidence(operation,sale,gross)
        SELECT e.operation,e.sale,e.gross FROM cp_expected e
        JOIN cloudpayments_orders p ON p.order_id=e.sale
        WHERE NOT EXISTS(SELECT FROM cp_lines WHERE operation=e.operation)
         AND NOT EXISTS(SELECT FROM cp_credit_evidence WHERE operation=e.operation)
         AND p.terminal_public_id=$1 AND NOT p.is_test AND p.fiscal_source<>'npd_kkt'
        LIMIT 200 ON CONFLICT DO NOTHING",
    )
    .bind(&s.config.cloudpayments_public_id)
    .execute(&s.db)
    .await?;
    for _ in 0..8 {
        let job=sqlx::query_as::<_,(String,Uuid,i64,String,String)>("WITH candidate AS (
            SELECT e.operation,o.external_payment_id AS original,p.terminal_public_id AS terminal
            FROM cp_credit_evidence e JOIN orders o ON o.id=e.sale JOIN cloudpayments_orders p ON p.order_id=e.sale
            WHERE retry_at<=now() AND p.terminal_public_id=$1 AND NOT p.is_test AND o.external_payment_id IS NOT NULL
              AND NOT EXISTS(SELECT FROM cp_lines l WHERE l.operation=e.operation)
            ORDER BY retry_at,e.operation LIMIT 1 FOR UPDATE OF e SKIP LOCKED)
            UPDATE cp_credit_evidence e SET retry_at=now()+interval '30 minutes'
            FROM candidate c WHERE c.operation=e.operation RETURNING e.operation,e.sale,e.gross,c.original,c.terminal")
            .bind(&s.config.cloudpayments_public_id).fetch_optional(&s.db).await?;
        let Some((op, sale, gross, original, terminal)) = job else {
            break;
        };
        let Some(creds) = cloud_checkout::payment_credentials(s, false, false, Some(&terminal))
        else {
            break;
        };
        let Ok(tx) = op.parse::<u64>() else { continue };
        let Ok(Some(reply)) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider_call(s, &creds, "payments/get", json!({"TransactionId":tx}), None),
        )
        .await
        else {
            break;
        };
        if reply["Success"] != true {
            break;
        }
        if let Some((date, gateway, fee, net)) =
            api_row(&reply["Model"], &op, sale, gross, &original)
        {
            sqlx::query("UPDATE cp_credit_evidence SET payday=$2::text::date,gateway=$3,fee=$4,net=$5,checked_at=now(),
                retry_at=now()+interval '6 hours' WHERE operation=$1")
                .bind(op).bind(date).bind(gateway).bind(fee).bind(net).execute(&s.db).await?;
        }
    }
    Ok(())
}

fn signed(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Some(n) = s.strip_prefix('-') {
        seller_products::amount(n).map(|v| -v)
    } else {
        seller_products::amount(s)
    }
}

// Direct import of a single Russian CloudPayments reimbursement export.
// Keep foreign operations separate even when another site uses UUID invoices.
pub(super) fn report(raw: &str) -> Option<(String, String, Value, Value)> {
    use sha2::{Digest, Sha256};
    let mut csv = csv::ReaderBuilder::new()
        .delimiter(b';')
        .from_reader(raw.as_bytes());
    let h = csv.headers().ok()?;
    let column = |name: &str| h.iter().position(|v| v == name);
    if h.iter().collect::<BTreeSet<_>>().len() != h.len() {
        return None;
    }
    let cols = [
        "Номер",
        "Сайт",
        "# заказа",
        "Тип",
        "Сумма операции",
        "Валюта",
        "Сумма комиссии",
        "Сумма возмещения",
        "Валюта возмещения",
        "Дата возмещения",
        "Статус",
        "Сумма НДС (сверху) к сумме комиссии",
        "Банк",
    ]
    .map(column);
    let mut ops = BTreeSet::new();
    let (mut local, mut external) = (vec![], vec![]);
    let mut group = None;
    for record in csv.records() {
        let row = record.ok()?;
        let values = cols.map(|i| row.get(i?).map(str::trim));
        let [
            Some(op),
            Some(site),
            Some(order),
            Some(kind),
            Some(g),
            Some("RUB"),
            Some(f),
            Some(n),
            Some("RUB"),
            Some(d),
            Some(status),
            Some(tax),
            Some(bank),
        ] = values
        else {
            return None;
        };
        if bank.is_empty()
            || !cloud_checkout::transaction_id(op)
            || op.starts_with('0')
            || !ops.insert(op.to_owned())
            || ops.len() > 10000
        {
            return None;
        }
        let day = Date::parse(d, format_description!("[day].[month].[year]"))
            .ok()?
            .to_string();
        let k = (day, bank.to_lowercase());
        if group.as_ref().is_some_and(|v| v != &k) {
            return None;
        }
        group = Some(k);
        let requested = signed(g)?;
        let gross = match (kind, status, requested) {
            ("Оплата" | "Регулярная оплата" | "Оплата с созданием подписки", "Завершена", 1..) => {
                requested
            }
            ("Возврат", "Завершена", ..=-1) => requested,
            ("Оплата" | "Регулярная оплата" | "Оплата с созданием подписки", "Отклонена", 1..) => {
                0
            }
            _ => return None,
        };
        let fee = signed(f)? + if tax.is_empty() { 0 } else { signed(tax)? };
        let net = signed(n)?;
        if gross - fee != net || (gross >= 0 && fee < 0) {
            return None;
        }
        if site.eq_ignore_ascii_case("miropencart.ru") && gross != 0 {
            local.push(json!({"op":op,"sale":Uuid::parse_str(order).ok()?,"gateway":bank.to_ascii_lowercase(),"gross":gross,"fee":fee,"net":net}));
        } else {
            if site.is_empty()
                || site.len() > 128
                || !site
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-".contains(c))
            {
                return None;
            }
            external.push(json!({"op":op,"site":site,"gateway":bank.to_ascii_lowercase(),"gross":gross,"fee":fee,"net":net}));
        }
    }

    let (day, _) = group?;
    let hash = Sha256::digest(ops.into_iter().collect::<Vec<_>>().join(","));
    Some((
        format!(
            "cp-{day}-{}",
            hash.iter()
                .take(16)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        day,
        Value::Array(local),
        Value::Array(external),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_provider_amounts() {
        let mut m = json!({"Status":"Completed","Currency":"RUB","TestMode":false,"Type":0,
            "TransactionId":81,"InvoiceId":Uuid::nil(),"Amount":10.0,"TotalFee":4.76,"PayoutAmount":5.24,
            "GatewayName":"Tbank","PayoutDateIso":"2026-12-16T21:00:00"});
        let read = |v: &Value| api_row(v, "81", Uuid::nil(), 1000, "81");
        assert_eq!(
            read(&m),
            Some(("2026-12-17".into(), "tbank".into(), 476, 524))
        );
        m["PayoutAmount"] = json!(5.25);
        assert!(read(&m).is_none());
        m["PayoutDateIso"] = Value::Null;
        assert!(read(&m).is_none());
    }
    #[test]
    fn separate_sites_and_include_tax() {
        let csv = "Номер;Сайт;# заказа;Тип;Сумма операции;Валюта;Сумма комиссии;Сумма возмещения;Валюта возмещения;Дата возмещения;Статус;Сумма НДС (сверху) к сумме комиссии;Банк\n1;miropencart.ru;019af100-0000-7000-8000-000000000001;Оплата;10,00;RUB;3,9;5,24;RUB;17.12.2026;Завершена;0,86;TBank\n2;another;not-uuid;Регулярная оплата;1590,00;RUB;62,01;1514,35;RUB;17.12.2026;Завершена;13,64;TBank";
        let (_, day, local, foreign) = report(csv).unwrap();
        assert_eq!(day, "2026-12-17");
        assert_eq!(local[0]["fee"], 476);
        assert_eq!(foreign[0]["net"], 151435);
        assert!(report(&csv.replace("0,86", "0,85")).is_none());
        assert!(report(&csv.replace("2;another", "1;another")).is_none());
        assert!(report(&csv.replacen("TBank", "Other", 1)).is_none());
    }
    #[test]
    #[ignore = "Optional private CSV from the merchant portal"]
    fn check_private_export() {
        let raw = std::fs::read_to_string(std::env::var("CP_EXPORT").unwrap()).unwrap();
        let (_, _, local, foreign) = report(&raw).expect("unsupported export");
        assert!(!local.as_array().unwrap().is_empty() || !foreign.as_array().unwrap().is_empty());
        assert!(foreign.is_array());
    }
}
