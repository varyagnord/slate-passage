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
        if let Ok(Some((email, m_title, end_str))) = sqlx::query_as::<_, (String, String, String)>(
            "SELECT u.email, m.title, to_char(s.current_period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
             FROM module_subscriptions s
             JOIN modules m ON m.id = s.module_id
             JOIN users u ON u.id = s.buyer_id
             WHERE s.id = $1",
        )
        .bind(subscription_id)
        .fetch_optional(&mut *tx)
        .await
        {
            let subject = if next_status == "canceled" {
                format!("Подписка «{m_title}» отменена")
            } else {
                format!("Подписка «{m_title}» поставлена на паузу")
            };
            let body = format!(
                "Здравствуйте!\n\nАвтопродление отключено. Оплаченный период сохраняется до {end_str}.\n\nМир OpenCart"
            );
            let key = format!("{next_status}:{subscription_id}:{end_str}");
            let _ = crate::services::subscription_billing::enqueue_notice(&mut tx, subscription_id, None, next_status, &email, &subject, &body, &key).await;
        }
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
        if let Err(err) = crate::services::subscription_billing::charge_claimed_renewals(&state).await {
            tracing::warn!(error = %err, "Subscription autopay charge iteration failed");
        }
        if let Err(err) = crate::services::subscription_billing::dispatch_fiscal_jobs(&state).await {
            tracing::warn!(error = %err, "Subscription fiscal dispatch iteration failed");
        }
        if let Err(err) = crate::services::subscription_billing::schedule_upcoming_and_dunning_notices(&state).await {
            tracing::warn!(error = %err, "Subscription notice schedule iteration failed");
        }
        if let Err(err) = crate::services::subscription_billing::dispatch_notices(&state).await {
            tracing::warn!(error = %err, "Subscription notice dispatch iteration failed");
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Reserve one invoice per paid period. A timeout is not a bank decline.
/// An invoice is never itself evidence of payment.
async fn process_due_renewals(state: &AppState) -> anyhow::Result<()> {
    let enabled=crate::services::subscription_billing::load_policy(&state.db).await.autopay_allowed();
    process_due_periods(state,enabled).await
}

async fn process_due_periods(state: &AppState, enabled:bool) -> anyhow::Result<()> {
    use crate::services::subscription_billing as sb;
    let is_test = state.config.cloudpayments_mode == "test";
    let mut reserve_tx = state.db.begin().await?;
    let source=if enabled{
        crate::routes::mspos::mode(&mut reserve_tx,state).await.ok()
    }else{None};
    let fiscal_source=source.as_deref().unwrap_or("paused");
    let reserved_rows: Vec<(
        Uuid, Uuid, String, String, i64, i64, String, serde_json::Value, Uuid,
    )> = sqlx::query_as(
        "WITH due AS (
          SELECT s.id, s.seller_id, s.current_period_end, s.price_kopecks, s.payment_provider,
            m.title AS module_title,
            CASE WHEN p.billing_model='support' THEN p.title ELSE m.title END AS line_title,
            p.billing_model, p.support_kopecks,
            coalesce(bu.email, '') AS buyer_email,
            coalesce(s.renewal_anchor, s.current_period_end) AS anchor,
            billing_months(p.interval_unit) AS months,
            (SELECT coalesce(max(cycle_number),0)+1 FROM subscription_invoices WHERE subscription_id=s.id) AS cycle
          FROM module_subscriptions s
          JOIN module_subscription_plans p
            ON p.id=s.plan_id AND p.seller_id=s.seller_id AND p.module_id=s.module_id
          JOIN modules m ON m.id=s.module_id AND m.seller_id=s.seller_id
          JOIN users bu ON bu.id=s.buyer_id
          WHERE $1::text <> 'paused' AND p.support_kopecks IS NOT NULL AND (p.support_kopecks=0 OR p.support_schedule IS NOT NULL)
            AND commerce_allowed(s.seller_id,s.price_kopecks) AND s.current_period_end<=now()
            AND s.status IN ('active','trialing') AND s.auto_renew AND s.next_charge_at<=now()
            AND p.enabled AND p.interval_unit=s.mandate_interval AND p.price_kopecks=s.mandate_amount AND s.price_kopecks=p.price_kopecks
            AND NOT EXISTS (
              SELECT FROM subscription_invoices i
              WHERE i.subscription_id=s.id AND i.period_start=s.current_period_end
                AND i.status IN ('pending', 'paid') AND i.voided_at IS NULL
            )
          ORDER BY s.next_charge_at,s.id LIMIT 32 FOR UPDATE OF s SKIP LOCKED
        ), periods AS (
          SELECT due.*, ((anchor AT TIME ZONE 'UTC') + make_interval(months=>months+
             12*(extract(year from current_period_end AT TIME ZONE 'UTC')-extract(year from anchor AT TIME ZONE 'UTC'))::int
             +(extract(month from current_period_end AT TIME ZONE 'UTC')-extract(month from anchor AT TIME ZONE 'UTC'))::int)) AT TIME ZONE 'UTC' AS ends
          FROM due
        ), reserved AS (
          INSERT INTO subscription_invoices(
            subscription_id, cycle_number, kind, amount_kopecks, provider,
            period_start, period_end, receipt_lines, buyer_email, fiscal_source,
            is_test, terminal_public_id
          )
          SELECT id, cycle, 'renewal', price_kopecks, payment_provider,
            current_period_end, ends,
            subscription_lines(line_title, billing_model, price_kopecks, support_kopecks, current_period_end, ends),
            buyer_email, $1, $2, $3
          FROM periods WHERE ends > current_period_end
          ON CONFLICT DO NOTHING
          RETURNING id, subscription_id, amount_kopecks, buyer_email, receipt_lines
        ), touched AS (
          UPDATE module_subscriptions s
          SET renewal_anchor = coalesce(s.renewal_anchor, s.current_period_end),
              next_charge_at = NULL,
              updated_at = now()
          FROM reserved r
          WHERE s.id = r.subscription_id
        )
        SELECT r.id, p.seller_id, p.module_title, p.billing_model, r.amount_kopecks,
               coalesce(p.support_kopecks, 0)::bigint, r.buyer_email, r.receipt_lines, r.subscription_id
        FROM reserved r
        JOIN periods p ON p.id = r.subscription_id",
    )
    .bind(fiscal_source)
    .bind(is_test)
    .bind(&state.config.cloudpayments_public_id)
    .fetch_all(&mut *reserve_tx)
    .await?;

    for (inv_id, seller_id, module_title, model, amount_k, support_k, email, lines, _sub_id) in reserved_rows {
        let rp = sb::build_customer_receipt(
            &mut reserve_tx,
            seller_id,
            &module_title,
            &model,
            amount_k,
            support_k,
            &email,
            &lines,
            fiscal_source,
            is_test,
        )
        .await?;
        {
            sqlx::query("UPDATE subscription_invoices SET receipt_payload = $2 WHERE id = $1")
                .bind(inv_id)
                .bind(rp)
                .execute(&mut *reserve_tx)
                .await?;
        }
    }
    reserve_tx.commit().await?;

    let mut tx = state.db.begin().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE module_subscriptions
         SET status = 'expired',
             auto_renew = false,
             next_charge_at = NULL,
             next_dunning_at = NULL,
             updated_at = now()
         WHERE id IN (
           SELECT id FROM module_subscriptions
           WHERE (status = 'past_due' AND grace_until <= now())
              OR (status IN ('paused', 'canceled') AND current_period_end <= now())
              OR (status IN ('active', 'trialing') AND NOT auto_renew AND current_period_end <= now())
           ORDER BY coalesce(grace_until, current_period_end)
           LIMIT 32
           FOR UPDATE SKIP LOCKED
         )
         RETURNING id",
    )
    .fetch_all(&mut *tx)
    .await?;
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE license_grants g SET status='expired', rev_epoch=rev_epoch+1, updated_at=now()
             FROM module_subscriptions s
             WHERE s.id = ANY($1)
               AND g.id = s.license_id
               AND g.buyer_id = s.buyer_id
               AND g.module_id = s.module_id
               AND g.plan_kind = 'subscription_active' AND g.subscription_id=s.id
               AND g.status IN ('active', 'grace')
               AND g.expires_at <= now()
               AND coalesce(g.grace_until, now()) <= now()",
        )
        .bind(&ids)
        .execute(&mut *tx)
        .await?;

        for id in &ids {
            enqueue_subscription_webhook(&mut tx, *id, "subscription.expired", 0).await?;
        }

        let meta_rows: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
            "SELECT s.id, s.buyer_id, u.email, m.title
             FROM module_subscriptions s
             JOIN modules m ON m.id = s.module_id
             JOIN users u ON u.id = s.buyer_id
             WHERE s.id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();

        if !meta_rows.is_empty() {
            let mut n_sub_ids = Vec::new();
            let mut n_emails = Vec::new();
            let mut n_subjects = Vec::new();
            let mut n_keys = Vec::new();
            let mut u_ids = Vec::with_capacity(meta_rows.len());
            let mut u_titles = Vec::with_capacity(meta_rows.len());
            let mut u_keys = Vec::with_capacity(meta_rows.len());

            for (sid, buyer_id, email, m_title) in meta_rows {
                let subject = format!("Подписка «{m_title}» завершена");
                let key = format!("expired:{sid}");
                if !email.is_empty() {
                    n_sub_ids.push(sid);
                    n_emails.push(email);
                    n_subjects.push(subject.clone());
                    n_keys.push(key.clone());
                }
                u_ids.push(buyer_id);
                u_titles.push(subject);
                u_keys.push(key);
            }

            if !n_sub_ids.is_empty() {
                let notice_body = "Здравствуйте!\n\nЛьготный период подписки закончился. Вы можете оформить её снова в личном кабинете.\n\nМир OpenCart";
                let _ = sqlx::query(
                    "INSERT INTO subscription_notices
                        (subscription_id, invoice_id, kind, recipient_email, subject, body_text, dedupe_key)
                     SELECT sid, NULL, 'expired', email, subj, $5, dkey
                     FROM UNNEST($1::uuid[], $2::text[], $3::text[], $4::text[]) AS t(sid, email, subj, dkey)
                     ON CONFLICT (dedupe_key) DO NOTHING",
                )
                .bind(&n_sub_ids)
                .bind(&n_emails)
                .bind(&n_subjects)
                .bind(&n_keys)
                .bind(notice_body)
                .execute(&mut *tx)
                .await;
            }

            let inbox_body = "Льготный период подписки закончился. Продлить или оформить подписку снова можно в кабинете.";
            let inserted_inbox: Vec<(Uuid, String)> = sqlx::query_as(
                "INSERT INTO user_notifications
                    (id, user_id, category, severity, title, body, href, dedupe_key)
                 SELECT uuidv7(), uid, 'orders_billing', 'warning', subj, $4, '/account#subscriptions', dkey
                 FROM UNNEST($1::uuid[], $2::text[], $3::text[]) AS t(uid, subj, dkey)
                 ON CONFLICT (user_id, dedupe_key) WHERE dedupe_key IS NOT NULL DO NOTHING
                 RETURNING user_id, title",
            )
            .bind(&u_ids)
            .bind(&u_titles)
            .bind(&u_keys)
            .bind(inbox_body)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default();

            if !inserted_inbox.is_empty() {
                let push_on: bool = sqlx::query_scalar(
                    "SELECT web_push_enabled FROM site_push_settings WHERE id = 1",
                )
                .fetch_optional(&mut *tx)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if push_on {
                    let p_uids: Vec<Uuid> = inserted_inbox.iter().map(|r| r.0).collect();
                    let p_titles: Vec<String> = inserted_inbox.into_iter().map(|r| r.1).collect();
                    let _ = sqlx::query(
                        "INSERT INTO web_push_outbox
                            (id, subscription_id, user_id, category, urgency, title, body, url, tag, is_broadcast)
                         SELECT uuidv7(), s.id, t.uid, 'orders_billing', 'high', t.subj, $3, '/account#subscriptions', 'sub-billing', FALSE
                         FROM UNNEST($1::uuid[], $2::text[]) AS t(uid, subj)
                         JOIN web_push_subscriptions s ON s.user_id = t.uid AND s.revoked_at IS NULL
                         LEFT JOIN user_notification_prefs p ON p.user_id = t.uid
                         WHERE COALESCE(p.notify_orders_billing, TRUE)",
                    )
                    .bind(&p_uids)
                    .bind(&p_titles)
                    .bind(inbox_body)
                    .execute(&mut *tx)
                    .await;
                }
            }
        }
    }
    tx.commit().await?;
    if !ids.is_empty() {
        state.cache.bump_licensing();
        crate::services::web_push::wake_worker();
    }
    Ok(())
}

/// Only call after verifying the bank event and merchant account. The caller must
/// book the payment ledger in this same transaction on Ok(true).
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
    // Take locks in cancellation order. A waiter must read the post-commit invoice.
    sqlx::query("SELECT id FROM module_subscriptions WHERE id=(SELECT subscription_id FROM subscription_invoices WHERE id=$1) FOR UPDATE")
        .bind(invoice).fetch_one(&mut **tx).await?;
    let (sub,cycle,status,prior,allowed):(Uuid,i32,String,Option<String>,bool)=sqlx::query_as(
        "SELECT s.id,i.cycle_number,i.status,i.provider_tx_id,
            s.auto_renew AND s.status IN ('active','trialing','past_due') AND s.current_period_end=i.period_start
            AND i.period_end>i.period_start AND s.price_kopecks=i.amount_kopecks AND i.voided_at IS NULL
            AND i.receipt_lines IS NOT NULL AND (SELECT sum((l->>'amount_kopecks')::bigint)
                 FROM jsonb_array_elements(i.receipt_lines) l)=i.amount_kopecks
         FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
         WHERE i.id=$1 AND i.provider=$2 AND s.payment_provider=$2 AND i.amount_kopecks=$3 FOR UPDATE OF i")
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
    sqlx::query("INSERT INTO subscription_receipt_jobs(invoice_id,kind,lines,electronic_kopecks,offset_kopecks,state,installment,due_at)
        SELECT id,'income',receipt_lines,amount_kopecks,0,'pending',1,now() FROM subscription_invoices WHERE id=$1
        UNION ALL
        SELECT i.id,'support_offset',jsonb_build_array(line || jsonb_build_object('method',4,'amount_kopecks',part.amount,
            'label',left(line->>'label',104)||' · этап '||part.seq)),0,part.amount,'awaiting_service',part.seq,part.due
        FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
        JOIN module_subscription_plans p ON p.id=s.plan_id CROSS JOIN LATERAL jsonb_array_elements(i.receipt_lines) line
        CROSS JOIN LATERAL support_installments((line->>'amount_kopecks')::bigint,i.period_start,i.period_end,
            CASE WHEN p.support_schedule='monthly' THEN billing_months(p.interval_unit) ELSE 1 END) part
        WHERE i.id=$1 AND line->>'method'='1'")
        .bind(invoice).execute(&mut **tx).await?;
    sqlx::query("UPDATE module_subscriptions s SET status='active',current_period_start=i.period_start,
        current_period_end=i.period_end,next_charge_at=i.period_end,grace_until=NULL,dunning_attempts=0,
        next_dunning_at=NULL,last_charge_error='',updated_at=now() FROM subscription_invoices i WHERE s.id=$1 AND i.id=$2")
        .bind(sub).bind(invoice).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE license_grants g SET status='active',expires_at=s.current_period_end,
        grace_until=NULL,rev_epoch=rev_epoch+1,updated_at=now() FROM module_subscriptions s
        WHERE s.id=$1 AND g.id=s.license_id AND g.module_id=s.module_id AND g.buyer_id=s.buyer_id
        AND g.plan_kind='subscription_active' AND g.subscription_id=s.id AND g.status IN ('active','grace')",
    )
    .bind(sub)
    .execute(&mut **tx)
    .await?;
    enqueue_subscription_webhook(tx, sub, "subscription.renewed", cycle).await?;
    if let Ok(Some((buyer_id, email, m_title, end_str))) = sqlx::query_as::<_, (Uuid, String, String, String)>(
        "SELECT s.buyer_id, coalesce(nullif(i.buyer_email, ''), u.email), m.title,
                to_char(i.period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         WHERE i.id = $1",
    )
    .bind(invoice)
    .fetch_optional(&mut **tx)
    .await
    {
        let rub = format!("{}.{:02}", amount / 100, (amount % 100).abs());
        let subject = format!("Подписка «{m_title}» продлена до {end_str}");
        let body = format!(
            "Здравствуйте!\n\nОплата {rub} ₽ прошла успешно. Подписка активна до {end_str}.\nЧек и детали: /subscriptions/invoices/{invoice}\n\nМир OpenCart"
        );
        let key = format!("paid:{invoice}");
        let _ = crate::services::subscription_billing::enqueue_notice(tx, sub, Some(invoice), "paid", &email, &subject, &body, &key).await;
        let _ = crate::services::notifications_hub::enqueue_subscription_tx(
            tx,
            buyer_id,
            "success",
            &subject,
            &format!("Списано {rub} ₽. Лицензия продлена до {end_str}."),
            &format!("/subscriptions/invoices/{invoice}"),
            &key,
        )
        .await;
    }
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
        sqlx::query("INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,verified_at,selling_state)
        VALUES($1,'Fixture','usn_no_vat','ip','Fixture',now(),'active') ON CONFLICT DO NOTHING").bind(seller).execute(&state.db).await?;
        let plan:Uuid=sqlx::query_scalar("INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
    VALUES($1,$2,uuidv7()::text,'fixture','updates_support','monthly',10000,3000,'period') RETURNING id").bind(module).bind(seller).fetch_one(&state.db).await?;
        for provider in ["cloudpayments", "tbank", "tochka", "yookassa"] {
            let sub:Uuid=sqlx::query_scalar("INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,
            current_period_start,current_period_end,next_charge_at,auto_renew,mandate_at,mandate_amount,mandate_interval,payment_token_cipher)
            VALUES($1,$2,$3,$4,$5,10000,'2024-01-01 UTC','2024-01-31 UTC',now(),true,now(),10000,'monthly','fake') RETURNING id")
            .bind(plan).bind(module).bind(seller).bind(buyer).bind(provider).fetch_one(&state.db).await?;
            tokio::try_join!(process_due_periods(&state,true), process_due_periods(&state,true))?;
            let rows:Vec<(Uuid,bool)>=sqlx::query_as("SELECT id,period_end='2024-02-29 UTC' FROM subscription_invoices WHERE subscription_id=$1")
            .bind(sub).fetch_all(&state.db).await?;
            assert_eq!(rows.len(), 1);
            assert!(rows[0].1);
            let id = rows[0].0;
            let lines: serde_json::Value =
                sqlx::query_scalar("SELECT receipt_lines FROM subscription_invoices WHERE id=$1")
                    .bind(id)
                    .fetch_one(&state.db)
                    .await?;
            assert_eq!(lines[0]["amount_kopecks"], 7000);
            assert_eq!(lines[1]["amount_kopecks"], 3000);
            assert_eq!(lines[0]["object"], 9);
            assert_eq!(lines[1]["object"], 4);
            assert_eq!(lines[0]["method"], 4);
            assert_eq!(lines[1]["method"], 1);
            let edit =
                sqlx::query("UPDATE module_subscription_plans SET support_kopecks=0 WHERE id=$1")
                    .bind(plan)
                    .execute(&state.db)
                    .await
                    .unwrap_err();
            assert_eq!(
                edit.as_database_error().and_then(|e| e.constraint()),
                Some("subscribed_terms")
            );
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
            // Simulate a lost acknowledgement and rollback before commit.
            assert!(apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "RUB").await?);
            tx.rollback().await?;
            let jobs_before: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM subscription_receipt_jobs WHERE invoice_id=$1",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?;
            assert_eq!(jobs_before, 0);
            let confirm = || async {
                let mut tx = state.db.begin().await?;
                let accepted =
                    apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "RUB").await?;
                tx.commit().await?;
                Ok::<_, anyhow::Error>(accepted)
            };
            let (first, second) = tokio::try_join!(confirm(), confirm())?;
            assert_ne!(first, second);
            let mut tx = state.db.begin().await?;
            assert!(!apply_verified_renewal(&mut tx, id, provider, "ref", 10000, "RUB").await?);
            assert!(
                apply_verified_renewal(&mut tx, id, provider, "another", 10000, "RUB")
                    .await
                    .is_err()
            );
            tx.commit().await?;
            process_due_periods(&state,true).await?;
            let next:Uuid=sqlx::query_scalar("SELECT id FROM subscription_invoices WHERE subscription_id=$1 AND period_end='2024-03-31 UTC'").bind(sub).fetch_one(&state.db).await?;
            set_buyer_subscription_state(&state, sub, Some(buyer), "canceled").await?;
            let mut tx = state.db.begin().await?;
            assert!(
                apply_verified_renewal(&mut tx, next, provider, "additional", 10000, "RUB")
                    .await
                    .is_err()
            );
            tx.rollback().await?;
            let jobs: Vec<(String,i64,i64,String)>=sqlx::query_as(
                "SELECT kind,electronic_kopecks,offset_kopecks,state FROM subscription_receipt_jobs WHERE invoice_id=$1 ORDER BY kind")
                .bind(id).fetch_all(&state.db).await?;
            assert_eq!(
                jobs,
                vec![
                    ("income".into(), 10000, 0, "pending".into()),
                    ("support_offset".into(), 0, 3000, "awaiting_service".into())
                ]
            );
            sqlx::query("DELETE FROM renewal_payments WHERE invoice_id=$1").bind(id).execute(&state.db).await?;
            sqlx::query("DELETE FROM subscription_receipt_jobs WHERE invoice_id=$1")
                .bind(id)
                .execute(&state.db)
                .await?;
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


/// Resume a paused or canceled subscription while it still has remaining paid time.
/// Never silently re-enables auto-renewal (stored card tokens are cleared on pause/cancel).
pub async fn resume_buyer_subscription(
    state: &AppState,
    subscription_id: Uuid,
    buyer_id: Uuid,
) -> anyhow::Result<bool> {
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE module_subscriptions
         SET status = 'active',
             auto_renew = FALSE,
             canceled_at = NULL,
             updated_at = now()
         WHERE id = $1 AND buyer_id = $2
           AND status IN ('paused', 'canceled')
           AND current_period_end > now()",
    )
    .bind(subscription_id)
    .bind(buyer_id)
    .execute(&mut *tx)
    .await?;
    let changed = updated.rows_affected() > 0;
    if changed {
        enqueue_subscription_webhook(&mut tx, subscription_id, "subscription.resumed", 0).await?;
    }
    tx.commit().await?;
    if changed {
        state.cache.bump_licensing();
    }
    Ok(changed)
}

/// Turn off auto-renewal while keeping the current paid period active.
/// Trigger `stop_renewal` clears payment_token_cipher and next_charge_at automatically.
pub async fn disable_buyer_auto_renew(
    state: &AppState,
    subscription_id: Uuid,
    buyer_id: Uuid,
) -> anyhow::Result<bool> {
    let mut tx = state.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE module_subscriptions
         SET auto_renew = FALSE,
             updated_at = now()
         WHERE id = $1 AND buyer_id = $2
           AND status IN ('trialing', 'active', 'past_due')
           AND auto_renew = TRUE",
    )
    .bind(subscription_id)
    .bind(buyer_id)
    .execute(&mut *tx)
    .await?;
    let changed = updated.rows_affected() > 0;
    if changed {
        enqueue_subscription_webhook(&mut tx, subscription_id, "subscription.auto_renew_disabled", 0).await?;
    }
    tx.commit().await?;
    if changed {
        state.cache.bump_licensing();
    }
    Ok(changed)
}

/// Settle an initial checkout or manual renewal invoice after verified acquiring callback.
/// Atomically marks invoice paid, creates 54-FZ receipt jobs (income + monthly support offsets),
/// updates subscription period, optionally stores encrypted recurring token with explicit consent,
/// extends linked license grant if applicable, and enqueues signed `subscription.*` webhook.
pub async fn settle_checkout_invoice(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    invoice_id: Uuid,
    provider: &str,
    reference: &str,
    amount_kopecks: i64,
    currency: &str,
    token_cipher: Option<&[u8]>,
    card_last4: Option<&str>,
) -> anyhow::Result<bool> {
    anyhow::ensure!(
        currency == "RUB"
            && amount_kopecks > 0
            && !reference.trim().is_empty()
            && reference.trim() == reference,
        "Invalid subscription settlement"
    );
    sqlx::query(
        "SELECT id FROM module_subscriptions
         WHERE id = (SELECT subscription_id FROM subscription_invoices WHERE id = $1)
         FOR UPDATE",
    )
    .bind(invoice_id)
    .fetch_one(&mut **tx)
    .await?;

    let row: (Uuid, i32, String, String, Option<String>, bool, String) = sqlx::query_as(
        "SELECT s.id, i.cycle_number, i.kind, i.status, i.provider_tx_id,
                i.auto_renew_requested, p.interval_unit
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN module_subscription_plans p ON p.id = s.plan_id
         WHERE i.id = $1 AND i.provider = $2 AND i.amount_kopecks = $3
           AND i.voided_at IS NULL
           AND i.receipt_lines IS NOT NULL
           AND (SELECT sum((l->>'amount_kopecks')::bigint)
                FROM jsonb_array_elements(i.receipt_lines) l) = i.amount_kopecks
         FOR UPDATE OF i",
    )
    .bind(invoice_id)
    .bind(provider)
    .bind(amount_kopecks)
    .fetch_one(&mut **tx)
    .await?;

    let (sub_id, cycle, inv_kind, status, prior_tx, auto_renew_req, interval_unit) = row;
    if status == "paid" && prior_tx.as_deref() == Some(reference) {
        return Ok(false);
    }
    anyhow::ensure!(status == "pending" && prior_tx.is_none(), "Invoice requires reconciliation");

    let updated = sqlx::query(
        "UPDATE subscription_invoices
         SET status = 'paid', provider_tx_id = $2, paid_at = now(), last_error = ''
         WHERE id = $1 AND status = 'pending' AND voided_at IS NULL AND provider_tx_id IS NULL",
    )
    .bind(invoice_id)
    .bind(reference)
    .execute(&mut **tx)
    .await?;
    anyhow::ensure!(updated.rows_affected() == 1, "Concurrent subscription settlement");

    // Enqueue 54-FZ fiscal jobs: immediate income receipt + monthly prepaid support offsets.
    sqlx::query(
        "INSERT INTO subscription_receipt_jobs
           (invoice_id, kind, lines, electronic_kopecks, offset_kopecks, state, installment, due_at)
         SELECT id, 'income', receipt_lines, amount_kopecks, 0, 'pending', 1, now()
         FROM subscription_invoices WHERE id = $1
         UNION ALL
         SELECT i.id, 'support_offset',
                jsonb_build_array(line || jsonb_build_object(
                    'method', 4,
                    'amount_kopecks', part.amount,
                    'label', left(line->>'label', 104) || ' · этап ' || part.seq
                )),
                0, part.amount, 'awaiting_service', part.seq, part.due
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN module_subscription_plans p ON p.id = s.plan_id
         CROSS JOIN LATERAL jsonb_array_elements(i.receipt_lines) line
         CROSS JOIN LATERAL support_installments(
             (line->>'amount_kopecks')::bigint,
             i.period_start,
             i.period_end,
             CASE WHEN p.support_schedule = 'monthly' THEN billing_months(p.interval_unit) ELSE 1 END
         ) part
         WHERE i.id = $1 AND line->>'method' = '1'",
    )
    .bind(invoice_id)
    .execute(&mut **tx)
    .await?;

    let enable_auto = auto_renew_req
        && token_cipher.is_some_and(|b| !b.is_empty())
        && provider != "bank_invoice";

    if enable_auto {
        sqlx::query(
            "UPDATE module_subscriptions s
             SET status = 'active',
                 current_period_start = i.period_start,
                 current_period_end = i.period_end,
                 renewal_anchor = i.period_start,
                 auto_renew = TRUE,
                 mandate_at = now(),
                 mandate_amount = i.amount_kopecks,
                 mandate_interval = $4,
                 payment_token_cipher = $5,
                 card_last4 = coalesce(nullif($6, ''), s.card_last4),
                 next_charge_at = i.period_end,
                 grace_until = NULL,
                 dunning_attempts = 0,
                 next_dunning_at = NULL,
                 canceled_at = NULL,
                 last_charge_error = '',
                 updated_at = now()
             FROM subscription_invoices i
             WHERE s.id = $1 AND i.id = $2 AND i.provider = $3",
        )
        .bind(sub_id)
        .bind(invoice_id)
        .bind(provider)
        .bind(&interval_unit)
        .bind(token_cipher)
        .bind(card_last4.unwrap_or(""))
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE module_subscriptions s
             SET status = 'active',
                 current_period_start = i.period_start,
                 current_period_end = i.period_end,
                 renewal_anchor = i.period_start,
                 auto_renew = FALSE,
                 card_last4 = coalesce(nullif($3, ''), s.card_last4),
                 next_charge_at = NULL,
                 grace_until = NULL,
                 dunning_attempts = 0,
                 next_dunning_at = NULL,
                 canceled_at = NULL,
                 last_charge_error = '',
                 updated_at = now()
             FROM subscription_invoices i
             WHERE s.id = $1 AND i.id = $2",
        )
        .bind(sub_id)
        .bind(invoice_id)
        .bind(card_last4.unwrap_or(""))
        .execute(&mut **tx)
        .await?;
    }

    // Extend linked license grant (for active_license / updates_support models).
    sqlx::query(
        "UPDATE license_grants g
         SET status = 'active',subscription_id=s.id,
             expires_at = GREATEST(coalesce(g.expires_at, i.period_end), i.period_end),
             grace_until = NULL,
             rev_epoch = g.rev_epoch + 1,
             updated_at = now()
         FROM module_subscriptions s
         JOIN subscription_invoices i ON i.id = $2
         WHERE s.id = $1
           AND g.id = s.license_id
           AND g.buyer_id = s.buyer_id
           AND g.module_id = s.module_id AND g.plan_kind='subscription_active' AND g.status IN ('active','expired') AND (g.subscription_id IS NULL OR g.subscription_id=s.id)",
    )
    .bind(sub_id)
    .bind(invoice_id)
    .execute(&mut **tx)
    .await?;

    let evt = if inv_kind == "initial" {
        "subscription.activated"
    } else {
        "subscription.renewed"
    };
    enqueue_subscription_webhook(tx, sub_id, evt, cycle).await?;
    if let Ok(Some((email, m_title, amt_k, end_date))) = sqlx::query_as::<_, (String, String, i64, String)>(
        "SELECT coalesce(nullif(i.buyer_email, ''), u.email),
                m.title,
                i.amount_kopecks,
                to_char(i.period_end AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY')
         FROM subscription_invoices i
         JOIN module_subscriptions s ON s.id = i.subscription_id
         JOIN modules m ON m.id = s.module_id
         JOIN users u ON u.id = s.buyer_id
         WHERE i.id = $1",
    )
    .bind(invoice_id)
    .fetch_optional(&mut **tx)
    .await
    {
        let rub = format!("{}.{:02}", amt_k / 100, (amt_k % 100).abs());
        let subject = if inv_kind == "initial" {
            format!("Подписка «{m_title}» оформлена")
        } else {
            format!("Подписка «{m_title}» продлена до {end_date}")
        };
        let body = format!(
            "Здравствуйте!\n\nОплата {rub} ₽ прошла успешно.\nДоступ и обновления активны до {end_date}.\nДетали счёта и чек 54-ФЗ: /subscriptions/invoices/{invoice_id}\n\nМир OpenCart"
        );
        let key = format!("paid:{invoice_id}");
        let _ = crate::services::subscription_billing::enqueue_notice(
            tx,
            sub_id,
            Some(invoice_id),
            "paid",
            &email,
            &subject,
            &body,
            &key,
        )
        .await;
    }
    Ok(true)
}
