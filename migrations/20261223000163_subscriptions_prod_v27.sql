-- Patch v27: Platform subscription policy toggle, reconcile audit log,
-- buyer/seller email notification outbox, and dunning reminder scheduling.

CREATE TABLE IF NOT EXISTS subscription_policy (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    revision BIGINT NOT NULL DEFAULT 1,
    mode TEXT NOT NULL DEFAULT 'manual_only' CHECK (mode IN ('off', 'manual_only', 'autopay')),
    remind_before_days SMALLINT NOT NULL DEFAULT 3 CHECK (remind_before_days BETWEEN 0 AND 14),
    dunning_days SMALLINT[] NOT NULL DEFAULT ARRAY[1, 3, 5]::smallint[],
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by UUID NULL
);

INSERT INTO subscription_policy (id, revision, mode, remind_before_days)
VALUES (1, 1, 'manual_only', 3)
ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS subscription_policy_history (
    revision BIGINT PRIMARY KEY,
    actor UUID NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('off', 'manual_only', 'autopay')),
    remind_before_days SMALLINT NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS subscription_reconcile_log (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    actor_id UUID NOT NULL,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('dispatch', 'fiscal_job')),
    invoice_id UUID NOT NULL REFERENCES subscription_invoices(id) ON DELETE CASCADE,
    job_kind TEXT NOT NULL DEFAULT '',
    installment INT NOT NULL DEFAULT 1,
    action TEXT NOT NULL CHECK (action IN ('confirm', 'decline', 'retry', 'void')),
    reference TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_sub_reconcile_log_created
    ON subscription_reconcile_log (created_at DESC);

CREATE TABLE IF NOT EXISTS subscription_notices (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    subscription_id UUID NOT NULL REFERENCES module_subscriptions(id) ON DELETE CASCADE,
    invoice_id UUID NULL REFERENCES subscription_invoices(id) ON DELETE SET NULL,
    kind TEXT NOT NULL CHECK (kind IN ('upcoming_renewal', 'paid', 'payment_failed', 'paused', 'canceled', 'expired', 'refunded')),
    recipient_email TEXT NOT NULL,
    subject TEXT NOT NULL,
    body_text TEXT NOT NULL,
    dedupe_key TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'failed', 'skipped')),
    attempts SMALLINT NOT NULL DEFAULT 0,
    last_error TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ NULL
);

CREATE INDEX IF NOT EXISTS idx_sub_notices_pending
    ON subscription_notices (created_at)
    WHERE state = 'pending';

ALTER TABLE module_subscriptions
    ADD COLUMN IF NOT EXISTS next_dunning_at TIMESTAMPTZ NULL,
    ADD COLUMN IF NOT EXISTS refunded_at TIMESTAMPTZ NULL;

CREATE INDEX IF NOT EXISTS idx_subs_dunning_due
    ON module_subscriptions (next_dunning_at)
    WHERE status = 'past_due' AND next_dunning_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_subs_upcoming_remind
    ON module_subscriptions (next_charge_at)
    WHERE status IN ('active', 'trialing') AND next_charge_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_sub_invoices_status_paid
    ON subscription_invoices (status, paid_at DESC);

DROP INDEX IF EXISTS renewal_period_once;

CREATE UNIQUE INDEX renewal_period_once
    ON subscription_invoices (subscription_id, period_start)
    WHERE status IN ('pending', 'paid') AND voided_at IS NULL;
