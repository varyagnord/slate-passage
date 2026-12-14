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
        let url = (s.config.primary_origin.scheme() == "https"
            && s.config.primary_origin.host_str() == Some("miropencart.ru"))
        .then_some("https://statusnpd.nalog.ru/api/v1/tracker/taxpayer_status");
        if next(&s, &client, url).await.is_err() {
            tracing::warn!("Ошибка очереди проверки статуса НПД");
        }
        tokio::time::sleep(Duration::from_secs(35)).await;
    }
}
async fn next(s: &AppState, client: &reqwest::Client, url: Option<&str>) -> anyhow::Result<()> {
    let mut tx = s.db.begin().await?;
    sqlx::query("UPDATE payout_npd_requests SET state='expired' WHERE state='queued' AND check_date<(now() AT TIME ZONE 'Europe/Moscow')::date")
        .execute(&mut *tx).await?;
    sqlx::query("SELECT enqueue_priority_checks()")
        .execute(&mut *tx)
        .await?;
    let Some(url) = url else {
        tx.commit().await?;
        return Ok(());
    };
    let request:Option<(Uuid,String,String,i32,i32)>=sqlx::query_as("SELECT q.id,q.inn,q.check_date::text,q.attempts+1,q.generation
        FROM payout_npd_requests q JOIN seller_profiles sp ON sp.user_id=q.seller_id AND sp.inn=q.inn
        JOIN payout_fns_throttle t ON t.singleton WHERE sp.verified_at IS NOT NULL AND sp.tax_regime='npd' AND sp.legal_type IN ('ip','self_employed_npd') AND q.state='queued' AND q.next_attempt<=now() AND t.next_call<=now()
        AND q.check_date=(now() AT TIME ZONE 'Europe/Moscow')::date ORDER BY q.priority DESC,q.next_attempt,q.id LIMIT 1 FOR UPDATE OF q,t SKIP LOCKED").fetch_optional(&mut *tx).await?;
    let Some((id, inn, date, attempt, generation)) = request else {
        tx.commit().await?;
        return Ok(());
    };
    sqlx::query(
        "UPDATE payout_fns_throttle SET next_call=clock_timestamp()+interval '35 seconds' WHERE singleton",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE payout_npd_requests SET attempts=$2,next_attempt=now()+interval '5 minutes' WHERE id=$1").bind(id).bind(attempt).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut http = None;
    let mut payload = None;
    if inn.len() == 12 && super::commission::validate_inn_checksum(&inn).is_ok() {
        if let Ok(resp) = client
            .post(url)
            .json(&json!({"inn":inn,"requestDate":date}))
            .send()
            .await
        {
            http = Some(resp.status().as_u16() as i32);
            payload = resp.json::<Value>().await.ok();
        }
    } else {
        http = Some(400);
    }
    let (state, reason) = classify(http, payload.as_ref(), attempt);
    let mut tx = s.db.begin().await?;
    // Use the same lock order as a manual recheck or a change of identity.
    sqlx::query("SELECT user_id FROM seller_profiles WHERE inn=$1 ORDER BY user_id FOR UPDATE")
        .bind(&inn)
        .execute(&mut *tx)
        .await?;
    let updated = sqlx::query(
        "UPDATE payout_npd_requests SET state=$2,reason=$5,
        next_attempt=now()+make_interval(secs=>least(1800,60*(1<<least(attempts,5))))
        WHERE id=$1 AND attempts=$3 AND generation=$4 AND state='queued'",
    )
    .bind(id)
    .bind(state)
    .bind(attempt)
    .bind(generation)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 1 {
        sqlx::query("INSERT INTO npd_attempts(request_id,generation,attempt,reason,http_status) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(generation).bind(attempt).bind(reason).bind(http).execute(&mut *tx).await?;
        if state != "queued" {
            let result = match state {
                "active" => "npd_active",
                "inactive" => "npd_inactive",
                _ => "error",
            };
            sqlx::query("INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload) VALUES($1,'fns_npd',$2::text::date,$3,$4)
              ON CONFLICT(inn,check_kind,check_date) DO UPDATE SET status=excluded.status,checked_at=now(),raw_payload=excluded.raw_payload")
              .bind(&inn).bind(date).bind(result).bind(json!({"request_id":id,"generation":generation,"reason":reason})).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

fn classify(http: Option<i32>, body: Option<&Value>, attempt: i32) -> (&'static str, &'static str) {
    let code = body.and_then(|v| v.get("code")).and_then(Value::as_str);
    let retry = if attempt >= 5 { "error" } else { "queued" };
    match http {
        Some(200) => match body.and_then(|v| v.get("status")).and_then(Value::as_bool) {
            Some(true) => ("active", "confirmed"),
            Some(false) => ("inactive", "not_registered"),
            None => (retry, "invalid_response"),
        },
        Some(400) | Some(422) if http == Some(400) || code == Some("validation.failed") => {
            ("error", "invalid_input")
        }
        Some(429) | Some(422)
            if http == Some(429) || code == Some("taxpayer.status.service.limited.error") =>
        {
            (retry, "rate_limit")
        }
        Some(422) if code == Some("taxpayer.status.service.unavailable.error") => {
            (retry, "unavailable")
        }
        Some(408 | 500..=599) | None => (retry, "unavailable"),
        _ => ("error", "unexpected_status"),
    }
}

#[test]
fn status_contract() {
    for (http, body, want) in [
        (200, json!({"status":true}), "active"),
        (200, json!({"status":false}), "inactive"),
        (422, json!({"code":"validation.failed"}), "error"),
        (
            422,
            json!({"code":"taxpayer.status.service.limited.error"}),
            "queued",
        ),
        (500, json!({"status":true}), "queued"),
        (200, json!({"status":"true"}), "queued"),
        (403, json!({}), "error"),
    ] {
        assert_eq!(classify(Some(http), Some(&body), 1).0, want);
    }
    assert_eq!(classify(None, None, 5).0, "error");
}

#[tokio::test]
#[ignore = "uses a disposable loopback PostgreSQL"]
async fn npd_http_roundtrip() -> anyhow::Result<()> {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    anyhow::ensure!(std::env::var("RENEWAL_FIXTURE").as_deref() == Ok("1"));
    let cfg = crate::config::AppConfig::from_env()?;
    anyhow::ensure!(
        cfg.database_url
            .starts_with("postgres://postgres:fixture@127.0.0.1:")
    );
    let db = sqlx::PgPool::connect(&cfg.database_url).await?;
    let state = AppState::new(db.clone(), cfg)?;
    let seller:Uuid=sqlx::query_scalar("INSERT INTO users(username,display_name,ref_code,is_seller,seller_status) VALUES('npd_http','Автор проверки','npd-http',true,'approved') RETURNING id").fetch_one(&db).await?;
    sqlx::query("INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at,selling_state,npd_own_work_confirmed_at)
        VALUES($1,'Автор','npd','ip','Автор','500100732259',now(),'active',now())").bind(seller).execute(&db).await?;
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(body): Json<Value>| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(body["inn"], "500100732259");
                assert_eq!(body["requestDate"].as_str().unwrap().len(), 10);
                if n == 0 {
                    (
                        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"code":"taxpayer.status.service.limited.error"})),
                    )
                } else {
                    (axum::http::StatusCode::OK, Json(json!({"status":n==1})))
                }
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    tokio::try_join!(
        next(&state, &http, Some(&url)),
        next(&state, &http, Some(&url))
    )?;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let reason: String =
        sqlx::query_scalar("SELECT reason FROM payout_npd_requests WHERE seller_id=$1")
            .bind(seller)
            .fetch_one(&db)
            .await?;
    assert_eq!(reason, "rate_limit");
    for expected in ["npd_active", "npd_inactive"] {
        sqlx::query("UPDATE payout_fns_throttle SET next_call=now()")
            .execute(&db)
            .await?;
        sqlx::query("UPDATE payout_npd_requests SET next_attempt=now(),state='queued',generation=generation+1 WHERE seller_id=$1").bind(seller).execute(&db).await?;
        next(&state, &http, Some(&url)).await?;
        let status: String = sqlx::query_scalar(
            "SELECT status FROM taxpayer_checks WHERE inn='500100732259' AND check_kind='fns_npd'",
        )
        .fetch_one(&db)
        .await?;
        assert_eq!(status, expected);
    }
    server.abort();
    Ok(())
}
