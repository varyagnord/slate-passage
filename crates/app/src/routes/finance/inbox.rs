// Only accepted reports expire. Untrusted attachments never approve tax records or move money.
use super::{AppError, AppState, admin_access};
use sqlx::{Acquire, PgConnection};
use std::time::Duration;

#[derive(serde::Deserialize)]
struct Message {
    epoch: i64,
    uid: i64,
    files: Vec<String>,
    removed: bool,
    #[serde(default)]
    empty: bool,
}

pub(super) async fn status(
    db: &mut PgConnection,
) -> Result<(String, String, i64, i64, bool, bool, String), AppError> {
    Ok(sqlx::query_as("SELECT
        coalesce(to_char(checked_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
        coalesce(to_char(accepted_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),''),
        accepted,rejected,coalesce(checked_at>now()-interval '16 minutes' AND failed_at IS NULL,false),
        EXISTS(SELECT FROM author_notify_channels c JOIN author_notification_prefs p ON p.seller_id=$1
           WHERE c.provider='max' AND c.enabled AND c.token_cipher IS NOT NULL AND p.max_enabled
             AND p.notify_payouts AND p.max_chat_id IS NOT NULL),
        coalesce(to_char(rejected_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),'')
        FROM cp_mail_status WHERE singleton").bind(admin_access::OWNER).fetch_one(db).await?)
}

async fn read(epoch: i64, last: i64, expired: i64) -> Option<Message> {
    let out = tokio::time::timeout(
        Duration::from_secs(42),
        tokio::process::Command::new("/usr/bin/python3")
            .env_clear()
            .args([
                "-I",
                "-B",
                "-c",
                include_str!("../../services/cp_inbox.py"),
                &epoch.to_string(),
                &last.to_string(),
                &expired.to_string(),
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() || out.stdout.len() > 24 * 1024 * 1024 {
        return None;
    }
    let m: Message = serde_json::from_slice(&out.stdout).ok()?;
    (m.epoch > 0 && m.uid >= 0 && (m.epoch != epoch || m.uid == 0 || m.uid > last)).then_some(m)
}

fn parse(files: &[String]) -> Option<Vec<serde_json::Value>> {
    if files.is_empty() || files.len() > 31 {
        return None;
    }
    let mut rows = Vec::new();
    for file in files {
        let (_, day, local, external) = super::super::cp_credits::report(file)?;
        for row in local.as_array()?.iter().chain(external.as_array()?) {
            if rows.len() >= 10000 {
                return None;
            }
            let mut item = row.clone();
            item["day"] = serde_json::json!(day);
            rows.push(item);
        }
    }
    (!rows.is_empty()).then_some(rows)
}

async fn poll(s: &AppState) -> Result<(), AppError> {
    if !std::path::Path::new("/run/secrets/miro-cp-imap").exists() {
        return Ok(());
    }
    let lease = sqlx::query_as::<_, (i64, i64)>(
        "UPDATE cp_mail_status SET next_poll=now()+interval '5 minutes'
        WHERE singleton AND next_poll<=now() RETURNING epoch,last_uid",
    )
    .fetch_optional(&s.db)
    .await?;
    let Some((epoch, last)) = lease else {
        return Ok(());
    };
    let expired=sqlx::query_scalar::<_,i64>("SELECT uid FROM cp_mail_processed WHERE epoch=$1 AND expire_at<=now() ORDER BY expire_at LIMIT 1").bind(epoch).fetch_optional(&s.db).await?.unwrap_or(0);
    let Some(msg) = read(epoch, last, expired).await else {
        sqlx::query(
            "UPDATE cp_mail_status SET failed_at=coalesce(failed_at,now()) WHERE singleton",
        )
        .execute(&s.db)
        .await?;
        return Ok(());
    };
    let mut tx = s.db.begin().await?;
    if msg.removed && expired > 0 && msg.epoch == epoch {
        sqlx::query("DELETE FROM cp_mail_processed WHERE epoch=$1 AND uid=$2")
            .bind(epoch)
            .bind(expired)
            .execute(&mut *tx)
            .await?;
    }
    let mut accepted = false;
    if msg.uid > 0
        && let Some(rows) = parse(&msg.files)
    {
        let mut save = tx.begin().await?;
        match super::store_reports(&mut save, rows).await {
            Ok(()) => {
                save.commit().await?;
                sqlx::query(
                    "INSERT INTO cp_mail_processed(epoch,uid) VALUES($1,$2) ON CONFLICT DO NOTHING",
                )
                .bind(msg.epoch)
                .bind(msg.uid)
                .execute(&mut *tx)
                .await?;
                accepted = true;
            }
            Err(AppError::BadRequest(_)) => {
                save.rollback().await?;
            }
            Err(e) => return Err(e),
        }
    }
    let empty = msg.uid > 0 && msg.empty && msg.files.is_empty();
    if empty {
        sqlx::query("INSERT INTO cp_mail_processed(epoch,uid) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(msg.epoch).bind(msg.uid).execute(&mut *tx).await?;
    }
    let written=sqlx::query("UPDATE cp_mail_status SET epoch=$1,last_uid=CASE WHEN $2>0 OR epoch<>$1 THEN $2 ELSE last_uid END,
        checked_at=now(), failed_at=NULL, received_at=CASE WHEN $2>0 THEN now() ELSE received_at END,
        accepted_at=CASE WHEN $3 THEN now() ELSE accepted_at END,
        rejected_at=CASE WHEN $2>0 AND NOT $3 AND NOT $6 THEN now() ELSE rejected_at END,
        accepted=accepted+$3::boolean::int,rejected=rejected+($2>0 AND NOT $3 AND NOT $6)::int,
        next_poll=CASE WHEN $2>0 THEN now() ELSE next_poll END WHERE singleton AND epoch=$4 AND last_uid=$5")
        .bind(msg.epoch).bind(msg.uid).bind(accepted).bind(epoch).bind(last).bind(empty).execute(&mut *tx).await?;
    if written.rows_affected() == 1 {
        tx.commit().await?
    }
    Ok(())
}

pub(super) async fn tick(s: &AppState) -> Result<(), AppError> {
    if poll(s).await.is_err() {
        tracing::warn!("Mail import pending");
    }
    let mut db = s.db.acquire().await?;
    let (_, route) = super::destination(&mut db).await?;
    let (bank, digest) = route.map(|r| (r.bank, r.digest)).unwrap_or_default();
    sqlx::query("WITH incoming AS (
        SELECT m.id,m.amount,(m.booked_at AT TIME ZONE 'Europe/Moscow')::date AS d,
         count(*) OVER(PARTITION BY (m.booked_at AT TIME ZONE 'Europe/Moscow')::date,m.amount) copies
        FROM payout_bank_postings m JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api
          AND st.bank=m.bank AND st.source_digest=m.source_digest AND st.beneficiary=''
        WHERE m.bank=$1 AND m.source_digest=$2 AND m.beneficiary='' AND m.direction='credit' AND m.currency='RUB'
          AND m.counterparty_inn='7710140679' AND m.document IS NULL AND m.reverses IS NULL
          AND m.booked_at>=now()-interval '7 days' AND m.booked_at<=now()
          AND NOT EXISTS(SELECT FROM cp_batches b WHERE b.posting=m.id)
          AND NOT EXISTS(SELECT FROM exchange_agent_matches x WHERE x.posting_id=m.id)
          AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation)
        ), totals AS (SELECT payday,sum(net) AS net,bool_and(income IS NOT NULL) AS known
          FROM cp_advice_lines WHERE gateway='tbank' GROUP BY payday)
        INSERT INTO payout_owner_notices(dedup,title,target)
        SELECT CASE WHEN t.net=i.amount AND known AND copies=1 THEN 'cp-match:' ELSE 'cp-gap:' END||i.id,
        CASE WHEN t.net=i.amount AND known AND copies=1 THEN 'CloudPayments · сверьте состав поступления и доход в Эльбе'
          ELSE 'Проверьте поступление Т-Банка и полноту реестров CloudPayments' END,
          '/admin/treasury#cp-reimbursements' FROM incoming i LEFT JOIN totals t ON i.d=t.payday
          WHERE (t.net=i.amount AND known AND copies=1) OR i.d<(now() AT TIME ZONE 'Europe/Moscow')::date
        UNION ALL SELECT 'cp-mail:'||to_char(rejected_at AT TIME ZONE 'Europe/Moscow','YYYYMMDD'),
          'Письмо с реестром не принято. Проверьте отправителя и формат вложения','/admin/treasury#cp-reimbursements'
          FROM cp_mail_status WHERE rejected_at>now()-interval '24 hours'
        UNION ALL SELECT 'cp-offline:'||to_char(coalesce(failed_at,checked_at),'YYYYMMDD'),
          'Нарушена связь с почтой реестров CloudPayments','/admin/treasury#cp-reimbursements' FROM cp_mail_status
          WHERE failed_at<now()-interval '15 minutes' OR checked_at<now()-interval '20 minutes'
        ON CONFLICT DO NOTHING").bind(bank).bind(digest).execute(&mut *db).await?;
    // Only the configured owner's personal MAX channel. Never reuse a public channel or a customer chat.
    sqlx::query("INSERT INTO author_notify_outbox(seller_id,provider,event_kind,dedupe_key,title,body,target_path,run_at)
        SELECT u.id,'max','payout','treasury:'||n.id,'Сверка CloudPayments',n.title,CASE WHEN n.dedup LIKE 'refund-delay:%' THEN '/admin/payments/refunds' ELSE '/admin/treasury#cp-reimbursements' END,now()
        FROM payout_owner_notices n JOIN users u ON u.id=$1 AND u.role_code='superadmin' AND NOT u.is_anonymized
        JOIN author_notification_prefs p ON p.seller_id=u.id AND p.notify_payouts AND p.max_enabled AND p.max_chat_id IS NOT NULL
        JOIN author_notify_channels c ON c.provider='max' AND c.enabled AND c.token_cipher IS NOT NULL
        WHERE (n.dedup LIKE 'cp-%' OR n.dedup LIKE 'refund-delay:%') AND n.read_at IS NULL AND n.created_at>now()-interval '24 hours'
          AND NOT EXISTS(SELECT FROM author_notify_outbox a WHERE a.seller_id=u.id AND a.provider='max' AND a.dedupe_key='treasury:'||n.id)
        ORDER BY n.created_at LIMIT 10 ON CONFLICT DO NOTHING").bind(admin_access::OWNER).execute(&mut *db).await?;
    Ok(())
}
