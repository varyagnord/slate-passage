//! Subscription lifecycle and invoice reservations. No external charge is sent here.
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

use crate::state::AppState;

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct SubscriptionPlanView {
    pub id: Uuid,
    pub module_id: Uuid,
    pub code: String,
    pub title: String,
    pub billing_model: String,
    pub interval_unit: String,
    pub price_kopecks: i64,
    pub trial_days: i16,
    pub grace_days: i16,
    pub enabled: bool,
}

/// Checks whether a buyer is entitled to download new module updates (either perpetual purchase
/// OR an active/grace subscription).
pub async fn has_active_update_entitlement(
    state: &AppState,
    module_id: Uuid,
    buyer_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM module_subscriptions
            WHERE module_id = $1 AND buyer_id = $2
              AND (
                (status IN ('trialing', 'active') AND current_period_end > now())
                OR (status = 'past_due' AND grace_until > now())
                OR (status IN ('paused','canceled') AND current_period_end > now())
              )
        )",
    )
    .bind(module_id)
    .bind(buyer_id)
    .fetch_one(&state.db)
    .await
}

/// Enqueues a signed `subscription.*` webhook event into the existing `seller_webhook_deliveries` outbox.
pub async fn enqueue_subscription_webhook(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    subscription_id: Uuid,
    event_type: &str,
    cycle_number: i32,
) -> anyhow::Result<()> {
    #[derive(sqlx::FromRow)]
    struct SubHookRow {
        module_id: Uuid,
        seller_id: Uuid,
        buyer_id: Uuid,
        plan_code: String,
        billing_model: String,
        status: String,
        price_kopecks: i64,
        period_end_iso: String,
        grace_iso: Option<String>,
        main_domain: Option<String>,
        test_domain: Option<String>,
        endpoint_generation: Uuid,
        enabled: bool,
        send_subscription_events: bool,
    }

    let row: Option<SubHookRow> = sqlx::query_as(
        "SELECT s.module_id, s.seller_id, s.buyer_id, p.code AS plan_code, p.billing_model,
                s.status, s.price_kopecks,
                to_char(s.current_period_end AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS period_end_iso,
                to_char(s.grace_until AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS grace_iso,
                g.main_domain, g.test_domain,
                i.endpoint_generation, i.enabled, i.send_subscription_events
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         JOIN seller_module_integrations i ON i.module_id = s.module_id
         LEFT JOIN license_grants g ON g.id = s.license_id
         WHERE s.id = $1",
    )
    .bind(subscription_id)
    .fetch_optional(&mut **tx)
    .await?;

    let Some(r) = row else {
        return Ok(());
    };
    if !r.enabled || !r.send_subscription_events {
        return Ok(());
    }

    let payload = json!({
        "subscription_id": subscription_id,
        "module_id": r.module_id,
        "buyer_id": r.buyer_id,
        "plan_code": r.plan_code,
        "billing_model": r.billing_model,
        "status": r.status,
        "price_kopecks": r.price_kopecks,
        "current_period_end": r.period_end_iso,
        "grace_until": r.grace_iso,
        "domains": { "main": r.main_domain, "test": r.test_domain },
        "cycle": cycle_number,
    });
    let event_key = format!("sub:{subscription_id}:{event_type}:{cycle_number}");

    let _ = sqlx::query(
        "INSERT INTO seller_webhook_deliveries
            (module_id, seller_id, item_id, event_type, event_key, endpoint_generation, payload)
         VALUES ($1, $2, NULL, $3, $4, $5, $6)
         ON CONFLICT (module_id, event_key) DO NOTHING",
    )
    .bind(r.module_id)
    .bind(r.seller_id)
    .bind(event_type)
    .bind(event_key)
    .bind(r.endpoint_generation)
    .bind(payload)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

/// Allows a buyer to pause or cancel auto-renewal (callable from `/account/subscriptions` OR TG/MAX button).
pub async fn set_buyer_subscription_state(
    state: &AppState,
    subscription_id: Uuid,
    buyer_id: Option<Uuid>,
    next_status: &str,
) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    let buyer_id = buyer_id.ok_or_else(|| anyhow::anyhow!("Не указан покупатель"))?;
    anyhow::ensure!(
        matches!(next_status, "paused" | "canceled"),
        "Недопустимый статус"
    );
    let updated = sqlx::query(
        "UPDATE module_subscriptions
         SET status = $3,
             auto_renew = FALSE,
             canceled_at = CASE WHEN $3 = 'canceled' THEN now() ELSE canceled_at END,
             updated_at = now()
         WHERE id = $1 AND buyer_id = $2
           AND (status IN ('trialing', 'active', 'past_due') OR (status='paused' AND $3='canceled'))",
    )
    .bind(subscription_id)
    .bind(buyer_id)
    .bind(next_status)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() > 0 {
        let evt = if next_status == "canceled" {
            "subscription.canceled"
        } else {
            "subscription.paused"
        };
        enqueue_subscription_webhook(&mut tx, subscription_id, evt, 0).await?;
    }
    tx.commit().await?;
    state.cache.bump_licensing();
    Ok(())
}

/// Background renewal & dunning worker (`FOR UPDATE SKIP LOCKED` via `idx_subs_due_renewal`).
pub async fn worker(state: AppState) {
    loop {
        if let Err(err) = process_due_renewals(&state).await {
            tracing::warn!(error = %err, "Subscription renewal worker iteration failed");
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Reserve one invoice per paid period. A timeout is not a bank decline.
/// An invoice is never itself evidence of payment.
async fn process_due_renewals(state: &AppState) -> anyhow::Result<()> {
    sqlx::query(
        "WITH due AS (
          SELECT s.id,s.current_period_end,s.price_kopecks,s.payment_provider,
            coalesce(s.renewal_anchor,s.current_period_end) AS anchor,
            CASE p.interval_unit WHEN 'monthly' THEN 1 WHEN 'quarterly' THEN 3 ELSE 12 END AS months,
            (SELECT coalesce(max(cycle_number),0)+1 FROM subscription_invoices WHERE subscription_id=s.id) AS cycle
          FROM module_subscriptions s JOIN module_subscription_plans p
            ON p.id=s.plan_id AND p.seller_id=s.seller_id AND p.module_id=s.module_id
          WHERE s.status IN ('active','trialing') AND s.auto_renew AND s.next_charge_at<=now()
            AND p.enabled AND p.interval_unit=s.mandate_interval AND p.price_kopecks=s.mandate_amount
            AND NOT EXISTS (SELECT FROM subscription_invoices i WHERE i.subscription_id=s.id AND i.period_start=s.current_period_end)
          ORDER BY s.next_charge_at,s.id LIMIT 32 FOR UPDATE OF s SKIP LOCKED
        ), reserved AS (
          INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,provider,period_start,period_end)
          SELECT id,cycle,price_kopecks,payment_provider,current_period_end,
            ((anchor AT TIME ZONE 'UTC') + make_interval(months=>months*cycle)) AT TIME ZONE 'UTC'
          FROM due ON CONFLICT DO NOTHING RETURNING subscription_id
        )
        UPDATE module_subscriptions s SET renewal_anchor=coalesce(renewal_anchor,current_period_end),
          next_charge_at=NULL, updated_at=now() FROM reserved WHERE s.id=reserved.subscription_id"
    ).execute(&state.db).await?;
    let mut tx = state.db.begin().await?;
    let ids:Vec<Uuid>=sqlx::query_scalar(
        "UPDATE module_subscriptions SET status='expired',auto_renew=false,updated_at=now()
         WHERE id IN (SELECT id FROM module_subscriptions WHERE status='past_due' AND grace_until<=now()
            ORDER BY grace_until LIMIT 32 FOR UPDATE SKIP LOCKED) RETURNING id"
    ).fetch_all(&mut *tx).await?;
    for id in &ids {
        sqlx::query("UPDATE license_grants g SET status='expired',rev_epoch=rev_epoch+1,updated_at=now()
            FROM module_subscriptions s WHERE s.id=$1 AND g.id=s.license_id AND g.buyer_id=s.buyer_id
            AND g.module_id=s.module_id AND g.plan_kind='subscription_active' AND g.status IN ('active','grace')
            AND g.expires_at<=now() AND coalesce(g.grace_until,now())<=now()")
            .bind(id).execute(&mut *tx).await?;
        enqueue_subscription_webhook(&mut tx, *id, "subscription.expired", 0).await?;
    }
    tx.commit().await?;
    if !ids.is_empty() {
        state.cache.bump_licensing();
    }
    Ok(())
}

/// Only call after verifying the bank event and merchant account. The caller must
/// book the ledger and fiscal outbox in this same transaction on Ok(true).
pub async fn apply_verified_renewal(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    invoice: Uuid,
    provider: &str,
    reference: &str,
    amount: i64,
    currency: &str,
) -> anyhow::Result<bool> {
    anyhow::ensure!(
        currency == "RUB"
            && amount > 0
            && !reference.trim().is_empty()
            && reference.trim() == reference,
        "Invalid settlement"
    );
    let (sub,cycle,status,prior,allowed):(Uuid,i32,String,Option<String>,bool)=sqlx::query_as(
        "SELECT s.id,i.cycle_number,i.status,i.provider_tx_id,
            s.auto_renew AND s.status IN ('active','trialing','past_due') AND s.current_period_end=i.period_start
            AND i.period_end>i.period_start AND s.price_kopecks=i.amount_kopecks AND i.voided_at IS NULL
         FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
         WHERE i.id=$1 AND i.provider=$2 AND s.payment_provider=$2 AND i.amount_kopecks=$3 FOR UPDATE OF s")
        .bind(invoice).bind(provider).bind(amount).fetch_one(&mut **tx).await?;
    if status == "paid" && prior.as_deref() == Some(reference) {
        return Ok(false);
    }
    anyhow::ensure!(
        allowed && status == "pending" && prior.is_none(),
        "Settlement requires reconciliation"
    );
    let updated = sqlx::query(
        "UPDATE subscription_invoices SET status='paid',provider_tx_id=$2,paid_at=now()
        WHERE id=$1 AND status='pending' AND voided_at IS NULL AND provider_tx_id IS NULL",
    )
    .bind(invoice)
    .bind(reference)
    .execute(&mut **tx)
    .await?;
    anyhow::ensure!(updated.rows_affected() == 1, "Concurrent settlement");
    sqlx::query("UPDATE module_subscriptions s SET status='active',current_period_start=i.period_start,
        current_period_end=i.period_end,next_charge_at=i.period_end,grace_until=NULL,dunning_attempts=0,
        last_charge_error='',updated_at=now() FROM subscription_invoices i WHERE s.id=$1 AND i.id=$2")
        .bind(sub).bind(invoice).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE license_grants g SET status='active',expires_at=s.current_period_end,
        grace_until=NULL,rev_epoch=rev_epoch+1,updated_at=now() FROM module_subscriptions s
        WHERE s.id=$1 AND g.id=s.license_id AND g.module_id=s.module_id AND g.buyer_id=s.buyer_id
        AND g.plan_kind='subscription_active' AND g.status IN ('active','grace')",
    )
    .bind(sub)
    .execute(&mut **tx)
    .await?;
    enqueue_subscription_webhook(tx, sub, "subscription.renewed", cycle).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable migrated fixture and RENEWAL_FIXTURE=1"]
    async fn renewal_races() -> anyhow::Result<()> {
        anyhow::ensure!(std::env::var("RENEWAL_FIXTURE").as_deref() == Ok("1"));
        let cfg = crate::config::AppConfig::from_env()?;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(5)
            .connect(&cfg.database_url)
            .await?;
        let state = AppState::new(pool, cfg)?;
        let (module, seller): (Uuid, Uuid) =
            sqlx::query_as("SELECT id,seller_id FROM modules LIMIT 1")
                .fetch_one(&state.db)
                .await?;
        let buyer: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE id<>$1 LIMIT 1")
            .bind(seller)
            .fetch_one(&state.db)
            .await?;
        let plan:Uuid=sqlx::query_scalar("INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks)
    VALUES($1,$2,uuidv7()::text,'fixture','updates_support','monthly',10000) RETURNING id").bind(module).bind(seller).fetch_one(&state.db).await?;
        for provider in ["cloudpayments", "tbank", "tochka", "yookassa"] {
            let sub:Uuid=sqlx::query_scalar("INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,
            current_period_start,current_period_end,next_charge_at,auto_renew,mandate_at,mandate_amount,mandate_interval,payment_token_cipher)
            VALUES($1,$2,$3,$4,$5,10000,'2024-01-01 UTC','2024-01-31 UTC',now(),true,now(),10000,'monthly','fake') RETURNING id")
            .bind(plan).bind(module).bind(seller).bind(buyer).bind(provider).fetch_one(&state.db).await?;
            tokio::try_join!(process_due_renewals(&state), process_due_renewals(&state))?;
            let rows:Vec<(Uuid,bool)>=sqlx::query_as("SELECT id,period_end='2024-02-29 UTC' FROM subscription_invoices WHERE subscription_id=$1")
            .bind(sub).fetch_all(&state.db).await?;
            assert_eq!(rows.len(), 1);
            assert!(rows[0].1);
            let id = rows[0].0;
            let mut tx = state.db.begin().await?;
            assert!(
                apply_verified_renewal(&mut tx, id, provider, "ref", 99, "RUB")
                    .await
                    .is_err()
            );
            assert!(
                apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "USD")
                    .await
                    .is_err()
            );
            assert!(apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "RUB").await?);
            assert!(!apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "RUB").await?);
            assert!(
                apply_verified_renewal(&mut tx, id, provider, "another", 10000, "RUB")
                    .await
                    .is_err()
            );
            tx.commit().await?;
            process_due_renewals(&state).await?;
            let next:Uuid=sqlx::query_scalar("SELECT id FROM subscription_invoices WHERE subscription_id=$1 AND period_end='2024-03-31 UTC'").bind(sub).fetch_one(&state.db).await?;
            set_buyer_subscription_state(&state, sub, Some(buyer), "canceled").await?;
            let mut tx = state.db.begin().await?;
            assert!(
                apply_verified_renewal(&mut tx, next, provider, "additional", 10000, "RUB")
                    .await
                    .is_err()
            );
            tx.rollback().await?;
            sqlx::query("DELETE FROM module_subscriptions WHERE id=$1")
                .bind(sub)
                .execute(&state.db)
                .await?;
        }
        sqlx::query("DELETE FROM module_subscription_plans WHERE id=$1")
            .bind(plan)
            .execute(&state.db)
            .await?;
        Ok(())
    }
}
