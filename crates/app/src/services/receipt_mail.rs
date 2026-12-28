//! A delivery notice, separate from the fiscal record. Only confirmed jobs enter this outbox.
use crate::state::AppState;
use anyhow::{Context, ensure};
use lettre::{AsyncTransport, Message, message::MultiPart};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

// The official viewer uses three decimal fields. Do not include email, order ID
// or amount. These URLs grant receipt access and must not enter application logs.
pub(crate) fn kontur_url(storage: &str, fd: &str, fp: &str) -> String {
    if storage.len() != 16 || fd.len() > 10 || fp.len() > 10 ||
        [storage,fd,fp].iter().any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit())) {
        return "https://cash-ntt.kontur.ru/".into();
    }
    format!("https://cash-ntt.kontur.ru/?fnSerialNumber={storage}&fiscalDocumentNumber={fd}&fiscalSignature={fp}")
}

#[derive(sqlx::FromRow)]
struct Notice {
    id: Uuid,
    order_id: Uuid,
    email: String,
    kind: String,
    amount: i64,
    storage: String,
    fd: String,
    fp: String,
    registration: String,
    stamp: String,
    label: String,
}
impl Notice {
    fn render(&self) -> anyhow::Result<(String, String, String)> {
        ensure!(self.amount > 0 && matches!(self.kind.as_str(), "Income" | "IncomeReturn"));
        for field in [&self.storage, &self.fd, &self.fp, &self.registration] {
            ensure!(
                !field.is_empty() && field.len() <= 16 && field.bytes().all(|v| v.is_ascii_digit())
            );
        }
        let heading = if self.label.starts_with("Агентское вознаграждение по заказу ") {
            "Чек на зачёт агентского вознаграждения"
        } else if self.kind == "Income" {
            "Чек об оплате"
        } else {
            "Чек возврата"
        };
        let date = OffsetDateTime::parse(&self.stamp, &Rfc3339)?;
        ensure!(date.offset().whole_seconds() == 10800);
        let when = format!(
            "{:02}.{:02}.{} · {:02}:{:02}:{:02} МСК",
            date.day(),
            u8::from(date.month()),
            date.year(),
            date.hour(),
            date.minute(),
            date.second()
        );
        let amount = format!("{},{:02} ₽", self.amount / 100, self.amount % 100);
        let title = format!("{heading} · {amount} · Мир OpenCart");
        let rows = [
            ("Дата расчёта", when.as_str()),
            ("РН ККТ", &self.registration),
            ("ФН", &self.storage),
            ("ФД", &self.fd),
            ("ФПД", &self.fp),
        ];
        let mut plain = format!(
            "{heading}  {amount}\n{}\nЗаказ {}\n",
            self.label, self.order_id
        );
        let mut details = String::new();
        for (name, value) in rows {
            plain.push_str(&format!("{name}  {value}\n"));
            details.push_str(&format!(r#"<tr><td style="padding:8px 0;color:#52617a">{name}</td><td align="right" style="padding:8px 0;font-weight:600">{value}</td></tr>"#));
        }
        let hint = "Чек откроется в Контур.ОФД. Если ссылка не сработает, введите ФН, ФД и ФПД из письма.";
        let link = kontur_url(&self.storage,&self.fd,&self.fp);
        plain.push_str(&format!(
            "{hint}\n{link}\nООО «АЛЬФА-ИТ» · ИНН 2900000310 · miropencart.ru"
        ));
        let label = self
            .label
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let order = self.order_id;
        let link = link.replace('&', "&amp;");
        let html = format!(
            r#"<!doctype html><html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"></head>
<body style="margin:0;background:#f1f4fa;color:#172541;font:15px/1.5 Arial,sans-serif">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0"><tr><td align="center" style="padding:24px 12px">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="max-width:550px">
<tr><td style="padding:0 6px 18px;font-size:20px;font-weight:bold"><span style="color:#244bdd">Мир</span> OpenCart</td></tr>
<tr><td style="padding:26px 20px;background:white;border-radius:20px">
<div style="color:#08604a;font-weight:bold">{heading}</div>
<div style="font-size:38px;line-height:1.35;font-weight:bold;letter-spacing:-1px">{amount}</div>
<p style="margin:8px 0 18px;overflow-wrap:anywhere">{label}</p>
<table width="100%" cellspacing="0" cellpadding="0" style="border-top:1px solid #dfe5f1;border-bottom:1px solid #dfe5f1;font-size:14px">{details}</table>
<p style="color:#445673;font-size:14px">{hint}</p>
<a style="display:block;text-align:center;padding:15px 6px;background:#234bd8;color:white;border-radius:12px;text-decoration:none;font-weight:bold" href="{link}">Открыть чек в Контур.ОФД →</a>
<p style="margin:16px 0 0;font-size:12px;overflow-wrap:anywhere;color:#53617a">Заказ {order}</p>
</td></tr>
<tr><td style="padding:18px 8px;color:#53617a;font-size:13px">ООО «АЛЬФА-ИТ» · ИНН 2900000310<br>miropencart.ru · <a style="color:#2445b4" href="https://miropencart.ru/contact-admin">Помощь с заказом</a></td></tr>
</table></td></tr></table></body></html>"#
        );
        Ok((title, plain, html))
    }
}

async fn one(s: &AppState) -> anyhow::Result<()> {
    // A lost SMTP acknowledgement requires reconciliation, never resubmit the fiscal operation.
    let notice=sqlx::query_as::<_,Notice>("WITH candidate AS (
    SELECT id FROM mspos_jobs WHERE delivery='site' AND ofd_at IS NOT NULL AND emailed IS NULL AND email_reserved IS NULL
    ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
    UPDATE mspos_jobs j SET email_reserved=now() FROM candidate c WHERE j.id=c.id
    RETURNING j.id,coalesce(j.order_id,j.fee_order,(SELECT coalesce(a.deal_id,o.fee_order) FROM agency_fee_events a LEFT JOIN mspos_jobs o ON o.id=a.original WHERE a.id=j.agency_event),(SELECT deal_id FROM exchange_card_receipts WHERE id=j.exchange_receipt),(SELECT invoice_id FROM subscription_receipt_jobs WHERE request_id=j.subscription_job)) AS order_id,j.body->>'email' AS email, j.kind,j.amount,j.proof->>'fn' AS storage,
    j.proof->>'fd' AS fd,j.proof->>'fp' AS fp,j.proof->>'registration' AS registration,
    j.proof->>'timestamp' AS stamp,j.body#>>'{Items,0,label}' AS label").fetch_optional(&s.db).await?;
    let Some(n) = notice else { return Ok(()) };
    let (subject, plain, html) = n.render()?;
    let (smtp, from, _) = super::mail::transport(&s.config.primary_origin)?;
    let message = Message::builder()
        .from(from)
        .to(n.email.parse()?)
        .subject(subject)
        .message_id(Some(format!(
            "<receipt-{}@{}>",
            n.id,
            s.config
                .primary_origin
                .host_str()
                .context("missing origin")?
        )))
        .multipart(MultiPart::alternative_plain_html(plain, html))?;
    smtp.send(message).await?;
    sqlx::query("UPDATE mspos_jobs SET emailed=now() WHERE id=$1")
        .bind(n.id)
        .execute(&s.db)
        .await?;
    Ok(())
}
pub async fn worker(s: AppState) {
    if std::env::var("MSPOS_MAIL").as_deref() != Ok("site") {
        return;
    }
    loop {
        if one(&s).await.is_err() {
            tracing::warn!("MSPOS mail requires reconciliation");
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notice() {
        let mut n = Notice {
            id: Uuid::nil(),
            order_id: Uuid::nil(),
            email: "preview@example.invalid".into(),
            kind: "Income".into(),
            amount: 1000,
            storage: "0000000000000000".into(),
            registration: "0000000000000000".into(),
            fd: "000".into(),
            fp: "0000000000".into(),
            stamp: "2026-12-15T12:34:56+03:00".into(),
            label: "Образец · Право использования модуля «Визитка магазина в Schema.org»".into(),
        };
        let (_, plain, html) = n.render().unwrap();
        assert!(
            plain.contains("10,00 ₽")
                && plain.contains("?fnSerialNumber=0000000000000000&fiscalDocumentNumber=000&fiscalSignature=0000000000")
                && html.contains("&amp;fiscalDocumentNumber=000&amp;fiscalSignature=0000000000")
                && kontur_url("0000000000000000", "1&x", "2") == "https://cash-ntt.kontur.ru/"
                && !html.contains(&n.email)
        );
        if let Ok(path) = std::env::var("MIRO_PREVIEW_OUT") {
            std::fs::write(path, html).unwrap();
        }
        n.kind = "IncomeReturn".into();
        n.label = "<img src=x>".into();
        let (subject, _, html) = n.render().unwrap();
        assert!(subject.contains("возврата") && html.contains("&lt;img") && !html.contains("<img"));
        n.fp = "</td>".into();
        assert!(n.render().is_err());
    }
}
