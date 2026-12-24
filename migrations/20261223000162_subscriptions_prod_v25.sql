-- Patch v25: Production subscriptions storefront checkout, acquiring, 54-FZ fiscalization
-- (CloudPayments + CloudKassir/Cloud-Cheки + MSPOS-K readiness) and self-service management.
-- Additive migration preserving all prior triggers, constraints and invariants (103-111).

-- 1. Plan merchandising metadata (allowed to change without breaking subscribed_terms trigger)
ALTER TABLE module_subscription_plans
  ADD COLUMN IF NOT EXISTS description TEXT NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS recommended BOOLEAN NOT NULL DEFAULT FALSE;

CREATE INDEX IF NOT EXISTS idx_sub_plans_module_enabled
  ON module_subscription_plans(module_id, enabled, billing_model, price_kopecks);

-- 2. Allow 'pending_payment' state on module_subscriptions before first verified payment.
-- Grants zero access in has_active_update_entitlement() and cannot trigger auto-renewal.
ALTER TABLE module_subscriptions
  DROP CONSTRAINT IF EXISTS module_subscriptions_status_check;

ALTER TABLE module_subscriptions
  ADD CONSTRAINT module_subscriptions_status_check
  CHECK (status IN ('pending_payment', 'trialing', 'active', 'past_due', 'paused', 'canceled', 'expired'));

-- Update stop_renewal trigger: only clear token/mandate on paused/canceled/expired or explicit auto_renew=false
-- (already compatible; keep exact behavior from migration 105).

CREATE INDEX IF NOT EXISTS idx_module_subs_seller_status
  ON module_subscriptions(seller_id, status, current_period_end DESC);

CREATE INDEX IF NOT EXISTS idx_module_subs_buyer_created
  ON module_subscriptions(buyer_id, created_at DESC);

-- 3. Storefront checkout, acquiring & 54-FZ receipt metadata on subscription_invoices
ALTER TABLE subscription_invoices
  ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'renewal'
    CHECK (kind IN ('initial', 'renewal', 'manual_renewal')),
  ADD COLUMN IF NOT EXISTS buyer_email TEXT NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS fiscal_source TEXT NULL
    CHECK (fiscal_source IS NULL OR fiscal_source IN ('cloud_kassir_own_kkt', 'cloud_checks', 'mspos', 'bank_invoice')),
  ADD COLUMN IF NOT EXISTS fiscal_receipt_url TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_number TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_document_number TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_sign TEXT NULL,
  ADD COLUMN IF NOT EXISTS is_test BOOLEAN NOT NULL DEFAULT FALSE,
  ADD COLUMN IF NOT EXISTS terminal_public_id TEXT NULL,
  ADD COLUMN IF NOT EXISTS payment_url TEXT NULL,
  ADD COLUMN IF NOT EXISTS provider_order_id TEXT NULL,
  ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ NULL,
  ADD COLUMN IF NOT EXISTS auto_renew_requested BOOLEAN NOT NULL DEFAULT FALSE,
  ADD COLUMN IF NOT EXISTS receipt_payload JSONB NULL,
  ADD COLUMN IF NOT EXISTS last_error TEXT NOT NULL DEFAULT '';

-- Expand fiscal_receipt_status to track submitted/reconcile cleanly without blind retries
ALTER TABLE subscription_invoices
  DROP CONSTRAINT IF EXISTS subscription_invoices_fiscal_receipt_status_check;

ALTER TABLE subscription_invoices
  ADD CONSTRAINT subscription_invoices_fiscal_receipt_status_check
  CHECK (fiscal_receipt_status IN ('pending', 'submitted', 'issued', 'reconcile', 'failed', 'not_required'));

CREATE INDEX IF NOT EXISTS idx_sub_invoices_pending_exp
  ON subscription_invoices(expires_at)
  WHERE status = 'pending' AND voided_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_sub_invoices_sub_created
  ON subscription_invoices(subscription_id, created_at DESC);

-- 4. Fiscal job delivery tracking on subscription_receipt_jobs
-- Unknown HTTP outcome stays in 'submitted'/'reconcile' and is NEVER auto-retried blindly.
ALTER TABLE subscription_receipt_jobs
  DROP CONSTRAINT IF EXISTS subscription_receipt_jobs_state_check;

ALTER TABLE subscription_receipt_jobs
  ADD CONSTRAINT subscription_receipt_jobs_state_check
  CHECK (state IN ('pending', 'awaiting_service', 'submitted', 'issued', 'voided', 'reconcile'));

ALTER TABLE subscription_receipt_jobs
  ADD COLUMN IF NOT EXISTS fiscal_url TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_number TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_document_number TEXT NULL,
  ADD COLUMN IF NOT EXISTS fiscal_sign TEXT NULL,
  ADD COLUMN IF NOT EXISTS request_id UUID NOT NULL DEFAULT uuidv7(),
  ADD COLUMN IF NOT EXISTS last_error TEXT NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS attempts SMALLINT NOT NULL DEFAULT 0,
  ADD COLUMN IF NOT EXISTS next_attempt_at TIMESTAMPTZ NULL,
  ADD COLUMN IF NOT EXISTS submitted_at TIMESTAMPTZ NULL,
  ADD COLUMN IF NOT EXISTS issued_at TIMESTAMPTZ NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_sub_receipt_jobs_request_id
  ON subscription_receipt_jobs(request_id);

CREATE INDEX IF NOT EXISTS idx_sub_receipt_jobs_dispatch
  ON subscription_receipt_jobs(next_attempt_at, created_at)
  WHERE state = 'pending';

-- 5. Keep trigger reserve_subscription_capacity safe for initial manual checkouts
-- (still checks commerce_allowed(seller, amount_kopecks) on every pending invoice!).
-- Ensure initial/manual invoices can be created with exact receipt_lines and settled idempotently.

-- 6. Extend post_renewal trigger so failed/paid transitions keep renewal_payments consistent
-- Note: post_renewal already fires on UPDATE OF status WHEN NEW.status='paid' AND OLD.status='pending'
-- and inserts into renewal_payments(invoice_id, provider, bank_reference, gross).
-- For initial/manual checkouts, settle_subscription_invoice sets status='paid' and provider_tx_id,
-- so post_renewal automatically records the payment into renewal_payments atomically!

-- 7. Helper view for admin subscriptions & 54-FZ fiscal queue
CREATE OR REPLACE VIEW subscription_fiscal_queue AS
SELECT
  j.invoice_id,
  j.kind,
  j.installment,
  j.state,
  j.electronic_kopecks,
  j.offset_kopecks,
  j.provider_document_id,
  j.fiscal_url,
  j.fiscal_number,
  j.fiscal_document_number,
  j.fiscal_sign,
  j.service_reference,
  j.last_error,
  j.attempts,
  j.due_at,
  j.submitted_at,
  j.issued_at,
  j.created_at,
  i.subscription_id,
  i.cycle_number,
  i.amount_kopecks,
  i.provider,
  i.fiscal_source,
  i.is_test,
  i.buyer_email,
  i.kind AS invoice_kind,
  s.seller_id,
  s.buyer_id,
  m.title AS module_title,
  p.title AS plan_title
FROM subscription_receipt_jobs j
JOIN subscription_invoices i ON i.id = j.invoice_id
JOIN module_subscriptions s ON s.id = i.subscription_id
JOIN module_subscription_plans p ON p.id = s.plan_id
JOIN modules m ON m.id = s.module_id;
