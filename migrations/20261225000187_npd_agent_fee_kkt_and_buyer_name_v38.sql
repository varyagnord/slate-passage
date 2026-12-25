-- v38: 54-FZ / 422-FZ NPD agent-fee KKT receipts (self_employed_npd without IP)
--      + buyer organization name persistence in agent reports & NPD summaries.
SET lock_timeout = '5s';

-- 1. Platform fiscal policy for KKT settlement with self-employed authors without IP status.
--    provision_income: Check #2 (Income, tag 1217 provision) on withheld agent commission (default).
--    expense_payout:   Alternative per FNS letter 29.10.2024 No. ZG-2-20/15925@ (Expense, tag 1054)
--                      on net payout to the self-employed individual (no separate commission receipt).
--    manual_off:       Automatic queueing disabled (manual accounting / split-settlement).
ALTER TABLE platform_fiscal_config
    ADD COLUMN IF NOT EXISTS npd_agent_fee_kkt_mode TEXT NOT NULL DEFAULT 'provision_income';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'platform_fiscal_config'::regclass
          AND conname = 'platform_fiscal_config_npd_agent_fee_kkt_mode_check'
    ) THEN
        ALTER TABLE platform_fiscal_config
            ADD CONSTRAINT platform_fiscal_config_npd_agent_fee_kkt_mode_check
            CHECK (npd_agent_fee_kkt_mode IN ('provision_income', 'expense_payout', 'manual_off'));
    END IF;
END $$;

-- 2. Freeze buyer organization name in accepted agent reports alongside npd_rate & npd_buyer_inn
--    so 6% B2B entries in "Moy Nalog" always have both INN and legal name.
ALTER TABLE payout_report_items
    ADD COLUMN IF NOT EXISTS npd_buyer_name TEXT;

CREATE OR REPLACE VIEW payout_report_rows AS
SELECT v.*,
       n.rate,
       n.buyer_inn,
       n.period AS npd_period,
       CASE WHEN n.order_id IS NOT NULL THEN n.period
            ELSE date_trunc('month', v.paid_at AT TIME ZONE 'Europe/Moscow')::date END AS report_period,
       n.buyer_name
FROM payout_reportable_sales v
JOIN payout_policy p ON p.singleton
LEFT JOIN npd_tax_positions n ON n.item_id = v.item_id
WHERE v.paid_at >= p.starts_at;

-- 3. Agent-fee KKT receipt ledger strictly scoped to self-employed individuals WITHOUT IP status
--    (legal_type = 'self_employed_npd'). IP-on-NPD and OOO are rejected at the database constraint layer.
CREATE TABLE IF NOT EXISTS npd_agent_fee_receipts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    report_version UUID NOT NULL REFERENCES payout_report_versions(id),
    seller_id UUID NOT NULL REFERENCES users(id),
    seller_legal_type TEXT NOT NULL CHECK (seller_legal_type = 'self_employed_npd'),
    seller_inn TEXT NOT NULL CHECK (seller_inn ~ '^[0-9]{12}$'),
    report_month DATE NOT NULL,
    report_revision INTEGER NOT NULL CHECK (report_revision > 0),
    receipt_mode TEXT NOT NULL CHECK (receipt_mode IN ('provision_income', 'expense_payout')),
    kkt_kind TEXT NOT NULL CHECK (kkt_kind IN ('Income', 'Expense')),
    payment_kind TEXT NOT NULL CHECK (payment_kind IN ('provision', 'electronic')),
    fiscal_route TEXT NOT NULL DEFAULT 'manual' CHECK (fiscal_route IN ('cloudkassir', 'mspos', 'manual')),
    gross_kopecks BIGINT NOT NULL CHECK (gross_kopecks > 0),
    fee_kopecks BIGINT NOT NULL CHECK (fee_kopecks >= 0),
    net_kopecks BIGINT NOT NULL CHECK (net_kopecks >= 0),
    amount_kopecks BIGINT NOT NULL CHECK (amount_kopecks > 0),
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'accepted', 'confirmed', 'review', 'manual')),
    body JSONB NOT NULL,
    first_attempt TIMESTAMPTZ,
    next_attempt TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error TEXT,
    provider_receipt_id TEXT UNIQUE,
    fiscal_number TEXT,
    document_number TEXT,
    fiscal_sign TEXT,
    receipt_url TEXT CHECK (receipt_url IS NULL OR receipt_url ~ '^https://'),
    manual_evidence TEXT,
    confirmed_by UUID REFERENCES users(id),
    confirmed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (report_version),
    CHECK (
        (receipt_mode = 'provision_income' AND kkt_kind = 'Income' AND payment_kind = 'provision')
        OR (receipt_mode = 'expense_payout' AND kkt_kind = 'Expense' AND payment_kind = 'electronic')
    ),
    CHECK (
        state <> 'confirmed' OR (
            confirmed_at IS NOT NULL AND (
                (fiscal_number IS NOT NULL AND document_number IS NOT NULL AND fiscal_sign IS NOT NULL)
                OR (manual_evidence IS NOT NULL AND length(btrim(manual_evidence)) BETWEEN 4 AND 160)
            )
        )
    )
);

CREATE OR REPLACE FUNCTION protect_confirmed_npd_agent_fee_receipt() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'npd_agent_fee_receipts rows are append-only and cannot be deleted';
    END IF;
    IF OLD.state = 'confirmed' THEN
        RAISE EXCEPTION 'confirmed npd_agent_fee_receipts row is immutable';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS npd_agent_fee_receipt_immutable ON npd_agent_fee_receipts;
CREATE TRIGGER npd_agent_fee_receipt_immutable
    BEFORE UPDATE OR DELETE ON npd_agent_fee_receipts
    FOR EACH ROW EXECUTE FUNCTION protect_confirmed_npd_agent_fee_receipt();

CREATE INDEX IF NOT EXISTS npd_agent_fee_queue_idx
    ON npd_agent_fee_receipts (next_attempt, id)
    WHERE state IN ('queued', 'sending') AND fiscal_route = 'cloudkassir';

CREATE INDEX IF NOT EXISTS npd_agent_fee_recent_idx
    ON npd_agent_fee_receipts (created_at DESC)
    INCLUDE (seller_id, report_month, receipt_mode, amount_kopecks, state, fiscal_route);

-- 4. Extend shared MSPOS-K device queue cleanly to support NPD agent-fee receipts
--    without weakening order or subscription invariants.
ALTER TABLE mspos_control
    ADD COLUMN IF NOT EXISTS npd_fee_sdk BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE mspos_jobs
    ADD COLUMN IF NOT EXISTS npd_fee_receipt_id UUID UNIQUE REFERENCES npd_agent_fee_receipts(id);

ALTER TABLE mspos_jobs DROP CONSTRAINT IF EXISTS mspos_jobs_kind_check;
ALTER TABLE mspos_jobs
    ADD CONSTRAINT mspos_jobs_kind_check CHECK (kind IN ('Income', 'IncomeReturn', 'Expense'));

ALTER TABLE mspos_jobs DROP CONSTRAINT IF EXISTS mspos_jobs_amount_check;
ALTER TABLE mspos_jobs
    ADD CONSTRAINT mspos_jobs_amount_check CHECK (
        (npd_fee_receipt_id IS NOT NULL AND amount BETWEEN 1 AND 240000000)
        OR (npd_fee_receipt_id IS NULL AND amount BETWEEN 1 AND 100000000)
    );

DO $$
DECLARE
    c RECORD;
BEGIN
    FOR c IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'mspos_jobs'::regclass
          AND contype = 'c'
          AND pg_get_constraintdef(oid) LIKE '%operation = ''sale''%'
    LOOP
        EXECUTE format('ALTER TABLE mspos_jobs DROP CONSTRAINT %I', c.conname);
    END LOOP;
END $$;

ALTER TABLE mspos_jobs
    ADD CONSTRAINT mspos_jobs_kind_operation_check CHECK (
        (npd_fee_receipt_id IS NOT NULL AND operation LIKE 'npd_fee:%' AND kind IN ('Income', 'Expense'))
        OR (npd_fee_receipt_id IS NULL AND (kind = 'Income') = (operation = 'sale'))
    );

ALTER TABLE mspos_jobs DROP CONSTRAINT IF EXISTS exactly_one_sale_source;
ALTER TABLE mspos_jobs
    ADD CONSTRAINT exactly_one_sale_source CHECK (num_nonnulls(order_id, subscription_job, npd_fee_receipt_id) = 1);

CREATE OR REPLACE FUNCTION record_npd_fee_receipt_proof() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.npd_fee_receipt_id IS NULL THEN
        RETURN NEW;
    END IF;
    IF NEW.ofd_at IS NOT NULL AND OLD.ofd_at IS NULL THEN
        UPDATE npd_agent_fee_receipts
        SET state = 'confirmed',
            confirmed_at = now(),
            provider_receipt_id = 'mspos-' || NEW.id::text,
            fiscal_number = NEW.proof->>'fn',
            document_number = NEW.proof->>'fd',
            fiscal_sign = NEW.proof->>'fp',
            receipt_url = 'https://cash-ntt.kontur.ru/?fnSerialNumber=' || (NEW.proof->>'fn')
                || '&fiscalDocumentNumber=' || (NEW.proof->>'fd')
                || '&fiscalSignature=' || (NEW.proof->>'fp'),
            last_error = NULL
        WHERE id = NEW.npd_fee_receipt_id
          AND state <> 'confirmed';
    ELSIF NEW.claimed_at IS NOT NULL AND OLD.claimed_at IS NULL THEN
        UPDATE npd_agent_fee_receipts
        SET state = 'sending',
            first_attempt = coalesce(first_attempt, now())
        WHERE id = NEW.npd_fee_receipt_id
          AND state IN ('queued', 'review');
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS npd_fee_receipt_proof ON mspos_jobs;
CREATE TRIGGER npd_fee_receipt_proof
    AFTER UPDATE OF claimed_at, ofd_at ON mspos_jobs
    FOR EACH ROW EXECUTE FUNCTION record_npd_fee_receipt_proof();

RESET lock_timeout;
