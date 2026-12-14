//! Author Subscriptions (Recurring Billing Engine)
//!
//! Supports both OpenCart-friendly subscription models:
//! - `active_license`: SaaS / recurring license (active while paid + grace period)
//! - `updates_support`: perpetual usage of downloaded version + recurring access to updates & support
//!
//! Integrates seamlessly with:
//! - Existing `seller_webhook_deliveries` (`subscription.created`, `subscription.renewed`,
//!   `subscription.past_due`, `subscription.canceled`, `subscription.expired`)
//! - Pull Introspection API (`/api/v1/seller/subscriptions/{id}` & `/check`)
//! - Built-in Ed25519 `license_grants` (auto-extends `expires_at` / sets `grace_until`)
//! - Dunning schedule (`T+1d`, `T+3d`, `T+5d`) with interactive Telegram/MAX buyer notifications.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

use crate::state::AppState;

/// Dunning retry offsets in hours: attempt 1 -> +24h, attempt 2 -> +48h, attempt 3 -> +48h.
pub const DUNNING_OFFSETS_HOURS: [i64; 3] = [24, 48, 48];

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

pub fn interval_days(unit: &str) -> i64 {
    match unit {
        "monthly" => 30,
        "quarterly" => 90,
        "yearly" => 365,
        _ => 30,
    }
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
    let buyer_id = buyer_id.ok_or_else(||anyhow::anyhow!("Не указан покупатель"))?;
    anyhow::ensure!(matches!(next_status,"paused"|"canceled"), "Недопустимый статус");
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

async fn process_due_renewals(state: &AppState) -> anyhow::Result<()> {
    #[derive(sqlx::FromRow)]
    struct DueSub {
        id: Uuid,
        license_id: Option<Uuid>,
        status: String,
        dunning_attempts: i16,
        grace_days: i16,
        grace_expired: bool,
    }

    let mut tx = state.db.begin().await?;
    let due: Vec<DueSub> = sqlx::query_as(
        "SELECT s.id, s.license_id, s.status, s.dunning_attempts, p.grace_days,
                (s.grace_until IS NOT NULL AND s.grace_until <= now()) AS grace_expired
         FROM module_subscriptions s
         JOIN module_subscription_plans p ON p.id = s.plan_id
         WHERE s.status IN ('trialing', 'active', 'past_due')
           AND s.auto_renew = TRUE
           AND s.next_charge_at <= now()
         ORDER BY s.next_charge_at ASC
         LIMIT 10
         FOR UPDATE OF s SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;

    for sub in due {
        // Expire subscriptions whose grace period has fully elapsed
        if sub.status == "past_due" && sub.grace_expired {
            sqlx::query(
                "UPDATE module_subscriptions SET status = 'expired', auto_renew = FALSE, updated_at = now() WHERE id = $1",
            )
            .bind(sub.id)
            .execute(&mut *tx)
            .await?;

            if let Some(lic_id) = sub.license_id {
                sqlx::query(
                    "UPDATE license_grants
                     SET status = CASE WHEN plan_kind = 'subscription_active' THEN 'expired' ELSE status END,
                         rev_epoch = rev_epoch + 1,
                         updated_at = now()
                     WHERE id = $1",
                )
                .bind(lic_id)
                .execute(&mut *tx)
                .await?;
            }
            let _ = enqueue_subscription_webhook(&mut tx, sub.id, "subscription.expired", 0).await;
        } else if sub.dunning_attempts == 0 && sub.status != "past_due" {
            // Transition into grace/dunning window until payment gateway callback confirms recurrent charge
            let offset_h = DUNNING_OFFSETS_HOURS[0];
            sqlx::query(
                "UPDATE module_subscriptions
                 SET status = 'past_due',
                     dunning_attempts = 1,
                     grace_until = COALESCE(grace_until, now() + make_interval(days => $2)),
                     next_charge_at = now() + make_interval(hours => $3),
                     updated_at = now()
                 WHERE id = $1",
            )
            .bind(sub.id)
            .bind(i32::from(sub.grace_days))
            .bind(offset_h as i32)
            .execute(&mut *tx)
            .await?;
            if let Some(lic_id) = sub.license_id {
                sqlx::query(
                    "UPDATE license_grants
                     SET status = CASE WHEN plan_kind = 'subscription_active' THEN 'grace' ELSE status END,
                         grace_until = now() + make_interval(days => $2),
                         updated_at = now()
                     WHERE id = $1",
                )
                .bind(lic_id)
                .bind(i32::from(sub.grace_days))
                .execute(&mut *tx)
                .await?;
            }
            let _ = enqueue_subscription_webhook(&mut tx, sub.id, "subscription.past_due", 1).await;
        }
    }

    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_days_maps_billing_cycles() {
        assert_eq!(interval_days("monthly"), 30);
        assert_eq!(interval_days("quarterly"), 90);
        assert_eq!(interval_days("yearly"), 365);
    }
}
