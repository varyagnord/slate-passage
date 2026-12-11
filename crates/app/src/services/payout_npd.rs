//! Queue explicit taxpayer-status checks, sharing one FNS request budget per database.
use crate::state::AppState;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

pub async fn run(s: AppState) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(65))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };
    loop {
        if next(&s, &client).await.is_err() {
            tracing::warn!("Ошибка очереди проверки статуса НПД");
        }
        tokio::time::sleep(Duration::from_secs(35)).await;
    }
}
async fn next(s: &AppState, client: &reqwest::Client) -> anyhow::Result<()> {
    let mut tx = s.db.begin().await?;
    sqlx::query("UPDATE payout_npd_requests SET state='expired' WHERE state='queued' AND check_date<(now() AT TIME ZONE 'Europe/Moscow')::date")
        .execute(&mut *tx).await?;
    let request:Option<(Uuid,String,String,i32)>=sqlx::query_as("SELECT q.id,q.inn,q.check_date::text,q.attempts+1
        FROM payout_npd_requests q JOIN seller_profiles sp ON sp.user_id=q.seller_id AND sp.inn=q.inn
        JOIN payout_fns_throttle t ON t.singleton WHERE q.state='queued' AND q.next_attempt<=now() AND t.next_call<=now()
        AND q.check_date=(now() AT TIME ZONE 'Europe/Moscow')::date ORDER BY q.next_attempt,q.id LIMIT 1 FOR UPDATE OF q,t SKIP LOCKED").fetch_optional(&mut *tx).await?;
    let Some((id, inn, date, attempt)) = request else {
        tx.commit().await?;
        return Ok(());
    };
    sqlx::query(
        "UPDATE payout_fns_throttle SET next_call=now()+interval '35 seconds' WHERE singleton",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE payout_npd_requests SET attempts=$2,next_attempt=now()+interval '5 minutes' WHERE id=$1").bind(id).bind(attempt).execute(&mut *tx).await?;
    tx.commit().await?;
    let response = client
        .post("https://statusnpd.nalog.ru/api/v1/tracker/taxpayer_status")
        .json(&json!({"inn":inn,"requestDate":date}))
        .send()
        .await;
    let payload: Option<Value> = match response {
        Ok(resp) if resp.status().is_success() => resp.json().await.ok(),
        _ => None,
    };
    let (state, result) = match payload
        .as_ref()
        .and_then(|v| v.get("status"))
        .and_then(Value::as_bool)
    {
        Some(true) => ("active", "npd_active"),
        Some(false) => ("inactive", "npd_inactive"),
        None if attempt >= 5 => ("error", "error"),
        None => return Ok(()),
    };
    let mut tx = s.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE payout_npd_requests SET state=$2 WHERE id=$1 AND attempts=$3 AND state='queued'",
    )
    .bind(id)
    .bind(state)
    .bind(attempt)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 1 {
        sqlx::query("INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload) VALUES($1,'fns_npd',$2::text::date,$3,$4)
            ON CONFLICT(inn,check_kind,check_date) DO UPDATE SET status=excluded.status,checked_at=now(),raw_payload=excluded.raw_payload WHERE taxpayer_checks.status='error'")
            .bind(inn).bind(date).bind(result).bind(json!({"request_id":id,"status":payload.and_then(|v|v.get("status").cloned())})).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
