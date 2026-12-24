SET LOCAL lock_timeout='3s';
-- Polling the register should never walk the history of completed receipts.
CREATE INDEX mspos_claimable ON mspos_jobs(created_at,id) WHERE claimed_at IS NULL;
CREATE INDEX renewal_candidates ON subscription_invoices(terminal_public_id,fiscal_source,is_test,created_at,id)
 WHERE kind='renewal' AND status='pending' AND voided_at IS NULL AND provider='cloudpayments' AND receipt_payload IS NOT NULL;
CREATE INDEX push_expired_leases ON web_push_outbox(next_retry_at) WHERE state='sending';
ALTER TABLE web_push_outbox ADD COLUMN reminder_key text;

-- Both delivery queues must recheck the subscription at dispatch time.
CREATE FUNCTION current_reminder(k text, buyer uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT EXISTS (
   SELECT FROM subscription_notices n
   JOIN module_subscriptions s ON s.id=n.subscription_id
   JOIN subscription_policy p ON p.id=1
   WHERE n.dedupe_key=k AND (buyer IS NULL OR s.buyer_id=buyer)
     AND ((n.kind='upcoming_renewal' AND p.reminders IN ('all','before')
       AND s.status IN ('active','trialing') AND s.current_period_end>now()
       AND s.current_period_end<=now()+make_interval(days=>p.remind_before_days)
       AND k='upcoming:'||s.id||':'||to_char(s.current_period_end AT TIME ZONE 'UTC','YYYY-MM-DD'))
     OR (n.kind='payment_failed' AND p.reminders IN ('all','failures')
       AND s.status='past_due' AND (s.grace_until IS NULL OR s.grace_until>now())
       AND EXISTS (SELECT FROM subscription_invoices i WHERE i.id=n.invoice_id
         AND i.subscription_id=s.id AND i.status IN ('failed','pending') AND i.voided_at IS NULL
         AND i.period_start=s.current_period_end)))
 )
$$;
CREATE INDEX import_batch_seller ON import_rows(batch,seller);
