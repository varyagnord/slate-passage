-- Source balances for the shadow reconciliation. Keep maturity on the original
-- credit. Attribute refunds to that same sale rather than delaying every debit.
CREATE VIEW payout_sale_balances AS
WITH eligible AS (
 SELECT i.id AS item_id,i.order_id,i.seller_id,i.sale_legal_model,i.seller_agreement_id,
        o.provider AS source,o.paid_at,b.reconciliation,i.line_total_kopecks,i.seller_net_kopecks,
        i.platform_fee_kopecks,i.applied_fee_bps,o.buyer_kind
 FROM order_items i JOIN orders o ON o.id=i.order_id JOIN modules m ON m.id=i.module_id
 LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
 LEFT JOIN business_orders b ON b.order_id=o.id
 WHERE o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND NOT m.is_demo
 AND i.sale_legal_model<>'direct_platform'
 AND ((o.provider='cloudpayments' AND c.is_test=false AND c.smoke=false)
   OR (o.provider='bank_invoice' AND b.is_test=false))
)
SELECT e.*,l.available_after,coalesce(l.amount_kopecks,0) + debits.amount AS remaining,
 CASE WHEN EXISTS (SELECT FROM order_items i WHERE i.order_id=e.order_id AND i.id<>e.item_id)
           THEN 'multi_line'
      WHEN e.source='bank_invoice' AND e.reconciliation<>'verified' THEN 'bank_review'
      WHEN l.id IS NULL OR l.amount_kopecks<>e.seller_net_kopecks THEN 'missing_credit'
      WHEN e.seller_agreement_id IS NULL OR e.sale_legal_model='legacy' THEN 'contract'
      WHEN EXISTS (SELECT FROM cloudpayments_refund_requests r WHERE r.order_id=e.order_id
                   AND r.status IN ('sending','sent','review')) THEN 'refund_pending'
      ELSE 'matched' END AS check_state
FROM eligible e LEFT JOIN ledger_entries l ON l.user_id=e.seller_id AND l.order_id=e.order_id
 AND l.entry_type='seller_pending_credit' AND l.idempotency_key=e.item_id::text||':seller_pending_credit'
CROSS JOIN LATERAL (SELECT coalesce(sum(d.amount_kopecks),0)::bigint AS amount FROM ledger_entries d
 WHERE d.user_id=e.seller_id AND d.order_id=e.order_id AND d.entry_type='refund_debit'
 AND NOT EXISTS (SELECT FROM order_items sibling WHERE sibling.order_id=e.order_id AND sibling.id<>e.item_id)) debits;

CREATE TABLE payout_policy (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 preferred_bank text NOT NULL DEFAULT 'tochka' CHECK(preferred_bank IN ('tochka','tbank')),
 min_business bigint NOT NULL DEFAULT 300000 CHECK(min_business BETWEEN 1 AND 1000000000),
 min_npd_tochka bigint NOT NULL DEFAULT 500000 CHECK(min_npd_tochka BETWEEN 1 AND 1000000000),
 min_npd_tbank bigint NOT NULL DEFAULT 250000 CHECK(min_npd_tbank BETWEEN 1 AND 1000000000),
 revision bigint NOT NULL DEFAULT 1
);
INSERT INTO payout_policy DEFAULT VALUES;

-- Rehearsals use physically separate balances. There is deliberately no FK
-- from simulated settlements to the marketplace ledger.
CREATE TABLE payout_trials (
 id uuid PRIMARY KEY DEFAULT uuidv7(), operator_id uuid NOT NULL REFERENCES users,
 bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 rail text NOT NULL CHECK(rail IN ('draft','npd','file')),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE payout_trial_items (
 id uuid PRIMARY KEY DEFAULT uuidv7(), trial_id uuid NOT NULL REFERENCES payout_trials,
 position smallint NOT NULL, amount bigint NOT NULL CHECK(amount>0),
 state text NOT NULL DEFAULT 'reserved' CHECK(state IN
 ('reserved','awaiting_signature','signed','processing','unknown','executed','rejected','returned','exported')),
 reference uuid NOT NULL DEFAULT uuidv7() UNIQUE,
 UNIQUE(trial_id,position)
);
CREATE TABLE payout_trial_events (
 id uuid PRIMARY KEY DEFAULT uuidv7(), item_id uuid NOT NULL REFERENCES payout_trial_items,
 event text NOT NULL, event_at timestamptz NOT NULL DEFAULT now(), UNIQUE(item_id,event)
);
CREATE TRIGGER payout_trial_events_immutable BEFORE UPDATE OR DELETE ON payout_trial_events
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

ALTER TABLE payout_policy
 ADD COLUMN mode text NOT NULL DEFAULT 'operating' CHECK(mode IN ('operating','nominal')),
 ADD COLUMN starts_at timestamptz NOT NULL DEFAULT now(),
 ADD COLUMN opening_balance bigint NOT NULL DEFAULT 0 CHECK(opening_balance=0);
CREATE TABLE payout_nominal_accounts (
 id uuid PRIMARY KEY DEFAULT uuidv7(), bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 organization text NOT NULL, elba_bank_id text NOT NULL,
 contract_reference text NOT NULL CHECK(length(trim(contract_reference)) BETWEEN 1 AND 160),
 registered_by uuid NOT NULL REFERENCES users, registered_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(organization,elba_bank_id), UNIQUE(id,bank)
);
ALTER TABLE payout_policy ADD COLUMN nominal_account uuid REFERENCES payout_nominal_accounts;
ALTER TABLE payout_policy ADD CHECK ((mode='nominal')=(nominal_account IS NOT NULL)),
 ADD FOREIGN KEY (nominal_account,preferred_bank) REFERENCES payout_nominal_accounts(id,bank);
CREATE TABLE payout_beneficiaries (
 account_id uuid NOT NULL REFERENCES payout_nominal_accounts, seller_id uuid NOT NULL REFERENCES users,
 bank_reference text NOT NULL CHECK(length(trim(bank_reference)) BETWEEN 1 AND 128),
 PRIMARY KEY(account_id,seller_id), UNIQUE(account_id,bank_reference)
);
CREATE TABLE payout_order_routes (
 order_id uuid PRIMARY KEY REFERENCES orders,
 mode text NOT NULL CHECK(mode IN ('operating','nominal')),
 preferred_bank text NOT NULL CHECK(preferred_bank IN ('tochka','tbank')),
 account_id uuid REFERENCES payout_nominal_accounts, beneficiary_ref text,
 FOREIGN KEY(account_id,preferred_bank) REFERENCES payout_nominal_accounts(id,bank),
 FOREIGN KEY(account_id,beneficiary_ref) REFERENCES payout_beneficiaries(account_id,bank_reference),
 CHECK ((mode='nominal')=(account_id IS NOT NULL)), CHECK ((mode='nominal')=(beneficiary_ref IS NOT NULL))
);
CREATE INDEX payout_order_route_source ON payout_order_routes(account_id,beneficiary_ref) WHERE account_id IS NOT NULL;
CREATE TRIGGER payout_order_routes_immutable BEFORE UPDATE OR DELETE ON payout_order_routes
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TRIGGER payout_nominal_accounts_immutable BEFORE UPDATE OR DELETE ON payout_nominal_accounts
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TABLE payout_policy_events (
 id uuid PRIMARY KEY DEFAULT uuidv7(),actor uuid NOT NULL REFERENCES users,
 action text NOT NULL,details jsonb NOT NULL,created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER payout_policy_events_immutable BEFORE UPDATE OR DELETE ON payout_policy_events
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TRIGGER payout_beneficiaries_immutable BEFORE UPDATE OR DELETE ON payout_beneficiaries
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
-- Evidence transcribed from the bank's statement and beneficiary register by the owner.
-- Elba separately verifies the invoice and payment amount before fulfilling the order.
CREATE TABLE payout_nominal_credits (
 order_id uuid PRIMARY KEY REFERENCES payout_order_routes,
 account_id uuid NOT NULL REFERENCES payout_nominal_accounts,
 bank_operation text NOT NULL CHECK(length(trim(bank_operation)) BETWEEN 1 AND 160),
 beneficiary_ref text NOT NULL,amount bigint NOT NULL CHECK(amount>0),
 value_date date NOT NULL,confirmed_by uuid NOT NULL REFERENCES users,confirmed_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(account_id,bank_operation),FOREIGN KEY(account_id,beneficiary_ref) REFERENCES payout_beneficiaries(account_id,bank_reference)
);
CREATE TRIGGER payout_nominal_credits_immutable BEFORE UPDATE OR DELETE ON payout_nominal_credits
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

-- Live pilot. Each instruction reserves exactly one sale. The chosen rail,
-- amount and identities cannot be edited once reserved.
CREATE TABLE payout_instructions (
 id uuid PRIMARY KEY DEFAULT uuidv7(), item_id uuid NOT NULL REFERENCES order_items,
 order_id uuid NOT NULL REFERENCES payout_order_routes, seller_id uuid NOT NULL REFERENCES users,
 mode text NOT NULL CHECK(mode IN ('operating','nominal')), bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 source_digest text NOT NULL,beneficiary_ref text,recipient_digest text NOT NULL,
 amount bigint NOT NULL CHECK(amount>0),report_ref text NOT NULL,
 reserved_by uuid NOT NULL REFERENCES users, reserved_at timestamptz NOT NULL DEFAULT now(),
 CHECK((mode='nominal')=(beneficiary_ref IS NOT NULL)), CHECK(seller_id<>reserved_by)
);
CREATE INDEX payout_instructions_item ON payout_instructions(item_id);
CREATE TRIGGER payout_instructions_immutable BEFORE UPDATE OR DELETE ON payout_instructions
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TABLE payout_instruction_events (
 id uuid PRIMARY KEY DEFAULT uuidv7(),instruction_id uuid NOT NULL REFERENCES payout_instructions,
 kind text NOT NULL CHECK(kind IN ('canceled','exported','submitted','unknown','rejected','executed','returned')),
 bank_operation text,actor uuid NOT NULL REFERENCES users,recorded_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX payout_events_latest ON payout_instruction_events(instruction_id,id DESC);
CREATE TABLE payout_statement_matches (
 bank text NOT NULL,source_digest text NOT NULL,operation text NOT NULL,value_date date NOT NULL,
 instruction_id uuid NOT NULL REFERENCES payout_instructions,kind text NOT NULL CHECK(kind IN ('executed','returned')),
 PRIMARY KEY(bank,source_digest,operation),UNIQUE(instruction_id,kind)
);
CREATE TRIGGER payout_statement_matches_immutable BEFORE UPDATE OR DELETE ON payout_statement_matches
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TRIGGER payout_instruction_events_immutable BEFORE UPDATE OR DELETE ON payout_instruction_events
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE VIEW payout_instruction_status AS
 SELECT i.*,coalesce(ev.kind,'reserved') AS state FROM payout_instructions i
 LEFT JOIN LATERAL (SELECT e.kind FROM payout_instruction_events e WHERE e.instruction_id=i.id ORDER BY e.id DESC LIMIT 1) ev ON true;

CREATE TABLE payout_recipient_versions (
 id uuid PRIMARY KEY DEFAULT uuidv7(), seller_id uuid NOT NULL REFERENCES users,recipient_digest text NOT NULL,
 masked_account text NOT NULL,document_ref text NOT NULL,registered_by uuid NOT NULL REFERENCES users,
 created_at timestamptz NOT NULL DEFAULT now(),usable_after timestamptz NOT NULL DEFAULT(now()+interval '24 hours'),
 CHECK(seller_id<>registered_by)
);
CREATE INDEX payout_recipient_latest ON payout_recipient_versions(seller_id,id DESC);
CREATE TRIGGER payout_recipient_versions_immutable BEFORE UPDATE OR DELETE ON payout_recipient_versions
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
ALTER TABLE payout_instructions ADD COLUMN recipient_version uuid NOT NULL REFERENCES payout_recipient_versions;
ALTER TABLE payout_instructions ADD COLUMN document_no bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
 ADD COLUMN recipient_name text NOT NULL, ADD COLUMN recipient_inn text NOT NULL,
 ADD COLUMN recipient_kpp text NOT NULL,ADD COLUMN source_account text NOT NULL,ADD COLUMN source_bik text NOT NULL;
ALTER TABLE payout_instruction_events ADD COLUMN evidence text;
CREATE TABLE payout_exports (
 instruction_id uuid PRIMARY KEY REFERENCES payout_instructions, digest text NOT NULL,created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER payout_exports_immutable BEFORE UPDATE OR DELETE ON payout_exports
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

ALTER TABLE payout_recipient_versions ADD COLUMN inn text NOT NULL;
-- Funds available for this marketplace, after external encumbrances, in the
-- bank or the beneficiary subaccount. Reserved items are deducted separately.
CREATE TABLE payout_fund_checks (
 id uuid PRIMARY KEY DEFAULT uuidv7(), bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 source_digest text NOT NULL,beneficiary text NOT NULL DEFAULT '', bank_reference text NOT NULL,
 amount bigint NOT NULL CHECK(amount>=0),checked_at timestamptz NOT NULL DEFAULT now(),
 checked_by uuid NOT NULL REFERENCES users, UNIQUE(source_digest,beneficiary,bank_reference)
);
CREATE INDEX payout_fund_checks_latest ON payout_fund_checks(source_digest,beneficiary,id DESC);
CREATE TRIGGER payout_fund_checks_immutable BEFORE UPDATE OR DELETE ON payout_fund_checks
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE payout_npd_requests (
 id uuid PRIMARY KEY DEFAULT uuidv7(),seller_id uuid NOT NULL REFERENCES users,inn text NOT NULL,
 check_date date NOT NULL,requested_by uuid NOT NULL REFERENCES users,attempts integer NOT NULL DEFAULT 0,
 next_attempt timestamptz NOT NULL DEFAULT now(),state text NOT NULL DEFAULT 'queued'
 CHECK(state IN ('queued','active','inactive','error')), UNIQUE(seller_id,inn,check_date)
);
CREATE TABLE payout_fns_throttle(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),next_call timestamptz NOT NULL DEFAULT now());
INSERT INTO payout_fns_throttle DEFAULT VALUES;

CREATE TABLE payout_bank_attempts (
 instruction_id uuid PRIMARY KEY REFERENCES payout_instructions, bank text NOT NULL,
 payload_sha256 text NOT NULL,created_at timestamptz NOT NULL DEFAULT now(),
 requested_by uuid NOT NULL REFERENCES users
);
CREATE TRIGGER payout_bank_attempts_immutable BEFORE UPDATE OR DELETE ON payout_bank_attempts
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
