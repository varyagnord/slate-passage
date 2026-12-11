-- The private pilot permits one paid order per rail. It does not enable public sales.
CREATE TABLE npd_pilots (
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 module_id uuid NOT NULL REFERENCES modules,
 seller_id uuid NOT NULL REFERENCES seller_profiles(user_id),
 card_buyer uuid NOT NULL REFERENCES users,
 invoice_buyer uuid NOT NULL REFERENCES users,
 invoice_inn text NOT NULL CHECK(invoice_inn ~ '^[0-9]{10}([0-9]{2})?$'),
 exemption_ref text NOT NULL CHECK(length(btrim(exemption_ref)) BETWEEN 4 AND 160),
 acquiring_ref text NOT NULL CHECK(length(btrim(acquiring_ref)) BETWEEN 4 AND 160),
 opened_by uuid NOT NULL REFERENCES users,
 opened_at timestamptz NOT NULL DEFAULT now(),
 closed_at timestamptz,
 CHECK (seller_id<>card_buyer AND seller_id<>invoice_buyer)
);
CREATE UNIQUE INDEX npd_one_open_pilot ON npd_pilots ((true)) WHERE closed_at IS NULL;

CREATE TABLE npd_orders (
 order_id uuid PRIMARY KEY REFERENCES orders,
 pilot_id uuid NOT NULL REFERENCES npd_pilots,
 kind text NOT NULL CHECK(kind IN ('b2c_individual','b2b_entity')),
 buyer_inn text,
 buyer_name text,
 seller_inn text NOT NULL CHECK(seller_inn ~ '^[0-9]{12}$'),
 seller_agreement uuid NOT NULL REFERENCES seller_agreements,
 account_digest text NOT NULL,
 bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 source_bik text NOT NULL CHECK(source_bik ~ '^[0-9]{9}$'),
 source_account text NOT NULL CHECK(source_account ~ '^[0-9]{20}$'),
 UNIQUE(pilot_id,kind),
 CHECK ((kind='b2b_entity' AND buyer_inn IS NOT NULL AND buyer_name IS NOT NULL)
     OR (kind='b2c_individual' AND buyer_inn IS NULL AND buyer_name IS NULL))
);
CREATE TRIGGER npd_order_immutable BEFORE UPDATE OR DELETE ON npd_orders
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE npd_collections (
 order_id uuid PRIMARY KEY REFERENCES npd_orders,
 received_at timestamptz NOT NULL,
 source text NOT NULL CHECK(source IN ('cloud_webhook','bank_statement','acquirer_report')),
 reference text NOT NULL CHECK(length(reference) BETWEEN 1 AND 160)
);
CREATE TRIGGER npd_collection_immutable BEFORE UPDATE OR DELETE ON npd_collections
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE npd_settlement_batches (
 posting_id uuid PRIMARY KEY REFERENCES payout_bank_postings,
 request_digest text NOT NULL CHECK(request_digest ~ '^[0-9a-f]{64}$'),
 evidence text NOT NULL CHECK(length(btrim(evidence)) BETWEEN 4 AND 160),
 actor uuid NOT NULL REFERENCES users,
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE npd_settlement_items (
 order_id uuid PRIMARY KEY REFERENCES npd_orders,
 posting_id uuid NOT NULL REFERENCES npd_settlement_batches,
 gross bigint NOT NULL CHECK(gross>0),
 acquiring_fee bigint NOT NULL CHECK(acquiring_fee>=0 AND acquiring_fee<gross)
);
CREATE TRIGGER npd_batch_immutable BEFORE UPDATE OR DELETE ON npd_settlement_batches
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TRIGGER npd_settlement_item_immutable BEFORE UPDATE OR DELETE ON npd_settlement_items
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

ALTER TABLE payout_bank_postings ADD COLUMN counterparty_inn text
 CHECK(counterparty_inn IS NULL OR counterparty_inn ~ '^[0-9]{10}([0-9]{2})?$');
ALTER TABLE cloudpayments_refunds ADD COLUMN occurred_at timestamptz;
CREATE TABLE npd_bank_refunds (
 posting_id uuid PRIMARY KEY REFERENCES payout_bank_postings,
 order_id uuid NOT NULL REFERENCES npd_orders,
 amount_kopecks bigint NOT NULL CHECK(amount_kopecks>0),
 evidence text NOT NULL CHECK(length(btrim(evidence)) BETWEEN 4 AND 160),
 actor uuid NOT NULL REFERENCES users
);
CREATE INDEX npd_bank_refunds_order ON npd_bank_refunds(order_id);
CREATE TRIGGER npd_bank_refund_immutable BEFORE UPDATE OR DELETE ON npd_bank_refunds
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE VIEW marketplace_refund_operations AS
 SELECT order_id,'cloud:'||transaction_id AS operation, amount_kopecks,occurred_at
 FROM cloudpayments_refunds
 UNION ALL
 SELECT r.order_id,'bank:'||r.posting_id::text,r.amount_kopecks,p.booked_at
 FROM npd_bank_refunds r JOIN payout_bank_postings p ON p.id=r.posting_id;

CREATE TABLE npd_receipt_jobs (
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 order_id uuid NOT NULL REFERENCES npd_orders,
 operation text NOT NULL,
 amount bigint NOT NULL CHECK(amount>0),
 kind text NOT NULL CHECK(kind IN ('Income','IncomeReturn')),
 body jsonb NOT NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','sending','accepted','confirmed','review')),
 first_attempt timestamptz,
 next_attempt timestamptz NOT NULL DEFAULT now(),
 receipt_id text UNIQUE REFERENCES cloudkassir_receipts,
 UNIQUE(order_id,operation)
);
CREATE UNIQUE INDEX npd_receipt_fiscal_identity ON cloudkassir_receipts(fiscal_number,document_number,fiscal_sign)
 WHERE source='npd_kkt';
CREATE INDEX npd_receipt_queue ON npd_receipt_jobs(next_attempt) WHERE state IN ('queued','sending');
ALTER TABLE cloudpayments_orders DROP CONSTRAINT cloudpayments_orders_fiscal_source_check;
ALTER TABLE cloudpayments_orders ADD CHECK(fiscal_source IN ('cloud_checks','cloud_kassir_own_kkt','npd_kkt'));

-- Evidence applies to one exact revision of a tax position (sale, or a particular refund).
CREATE TABLE npd_fns_evidence (
 order_id uuid NOT NULL REFERENCES npd_orders,
 operation text NOT NULL,
 method text NOT NULL CHECK(method IN ('kkt','manual')),
 evidence text NOT NULL CHECK(length(btrim(evidence)) BETWEEN 4 AND 160),
 actor uuid NOT NULL REFERENCES users,
 recorded_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(order_id,operation),
 UNIQUE(method,evidence)
);
CREATE TRIGGER npd_fns_evidence_immutable BEFORE UPDATE OR DELETE ON npd_fns_evidence
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE npd_month_drafts (
 seller_id uuid NOT NULL REFERENCES seller_profiles(user_id),
 period date NOT NULL,
 generated_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(seller_id,period)
);
ALTER TABLE payout_report_items
 ADD COLUMN npd_rate smallint CHECK(npd_rate IN (4,6)),
 ADD COLUMN npd_buyer_inn text,
 ADD COLUMN npd_tax_period date;

CREATE VIEW npd_tax_positions AS
 SELECT n.order_id,i.seller_id,i.module_id,i.id AS item_id,i.line_total_kopecks,
    i.platform_fee_kopecks,i.seller_net_kopecks,
    CASE n.kind WHEN 'b2c_individual' THEN 4 ELSE 6 END::smallint AS rate,
    n.buyer_inn,n.buyer_name,n.seller_inn,
    date_trunc('month',c.received_at AT TIME ZONE 'Europe/Moscow')::date AS period,
    c.received_at,coalesce(r.refunded,0)::bigint AS refunded
 FROM npd_orders n JOIN orders o ON o.id=n.order_id JOIN order_items i ON i.order_id=o.id
 LEFT JOIN npd_collections c ON c.order_id=o.id
 LEFT JOIN LATERAL(SELECT sum(amount_kopecks) AS refunded FROM marketplace_refund_operations WHERE order_id=o.id) r ON true
 WHERE o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL;

CREATE VIEW npd_tax_events AS
 SELECT n.order_id,n.seller_id,n.period,n.received_at AS movement_at,n.rate,n.buyer_inn,
    'sale'::text AS operation,n.line_total_kopecks AS amount,
    CASE WHEN n.period IS NULL THEN 'review'
      WHEN e.method IS NOT NULL THEN 'confirmed'
      WHEN n.rate=6 THEN 'manual'
      WHEN j.state='confirmed' THEN 'fns_check'
      ELSE coalesce(j.state,'review') END AS status
 FROM npd_tax_positions n LEFT JOIN npd_fns_evidence e ON e.order_id=n.order_id AND e.operation='sale'
 LEFT JOIN npd_receipt_jobs j ON j.order_id=n.order_id AND j.operation='sale'
 UNION ALL
 SELECT n.order_id,n.seller_id,n.period,r.occurred_at,n.rate,n.buyer_inn,r.operation,-r.amount_kopecks,
    CASE WHEN n.period IS NULL OR r.occurred_at IS NULL OR r.occurred_at<n.received_at THEN 'review'
      WHEN e.method IS NOT NULL THEN 'confirmed'
      WHEN n.rate=6 THEN 'manual'
      WHEN j.state='confirmed' THEN 'fns_check'
      ELSE coalesce(j.state,'review') END
 FROM npd_tax_positions n JOIN marketplace_refund_operations r ON r.order_id=n.order_id
 LEFT JOIN npd_fns_evidence e ON e.order_id=n.order_id AND e.operation=r.operation
 LEFT JOIN npd_receipt_jobs j ON j.order_id=n.order_id AND j.operation=r.operation;

CREATE OR REPLACE VIEW payout_reportable_sales AS
 SELECT v.*,coalesce(ref.gross_refund,0) AS gross_refund, v.platform_fee_kopecks-coalesce(ref.gross_refund,0)
      +(v.seller_net_kopecks-v.remaining) AS fee_after_refund
 FROM payout_sale_balances v LEFT JOIN LATERAL
 (SELECT sum(amount_kopecks)::bigint AS gross_refund FROM marketplace_refund_operations WHERE order_id=v.order_id) ref ON true
 WHERE v.sale_legal_model='agent' AND v.check_state='matched'
 AND coalesce(ref.gross_refund,0) BETWEEN v.seller_net_kopecks-v.remaining AND v.line_total_kopecks
 AND v.remaining>=0;

CREATE OR REPLACE VIEW payout_candidates AS
 SELECT v.*,r.mode,r.preferred_bank,r.account_id,r.beneficiary_ref,
 coalesce(n.source_bik,b.billing_snapshot#>>'{bank,bik}') AS bik,
 coalesce(n.source_account,b.billing_snapshot#>>'{bank,account}') AS account,
 ri.report_version,v.remaining-coalesce(t.booked,0)-coalesce(t.sent,0) AS free
 FROM payout_sale_balances v JOIN payout_order_routes r USING(order_id)
 LEFT JOIN business_orders b USING(order_id)
 LEFT JOIN npd_orders n USING(order_id)
 LEFT JOIN seller_profiles sp ON sp.user_id=v.seller_id
 JOIN payout_policy policy ON policy.singleton
 JOIN payout_report_items ri ON ri.item_id=v.item_id AND ri.amount=v.remaining
 JOIN current_payout_reports rep ON rep.id=ri.report_version AND rep.seller_id=v.seller_id AND rep.state='accepted'
 LEFT JOIN payout_item_totals t ON t.item_id=v.item_id
 WHERE v.check_state='matched' AND v.sale_legal_model='agent'
 AND v.available_after<=now() AND v.paid_at>=policy.starts_at
 AND (
    (n.order_id IS NULL AND sp.legal_type IN ('ooo','ip') AND sp.tax_regime<>'npd'
        AND v.source='bank_invoice' AND NOT b.is_test
        AND (r.mode='operating' OR EXISTS(SELECT FROM payout_nominal_credits c WHERE c.order_id=v.order_id AND c.account_id=r.account_id AND c.beneficiary_ref=r.beneficiary_ref)))
    OR (n.order_id IS NOT NULL AND sp.tax_regime='npd' AND sp.legal_type IN ('ip','self_employed_npd')
        AND r.mode='operating' AND EXISTS(SELECT FROM npd_settlement_items x WHERE x.order_id=v.order_id)
        AND EXISTS(SELECT FROM payout_reportable_sales x JOIN npd_tax_positions t ON t.item_id=x.item_id
             WHERE x.item_id=v.item_id AND x.gross_refund=ri.refunded AND x.line_total_kopecks=ri.gross
             AND x.fee_after_refund=ri.fee AND t.period=ri.npd_tax_period AND t.rate=ri.npd_rate
             AND t.buyer_inn IS NOT DISTINCT FROM ri.npd_buyer_inn)
        AND NOT EXISTS(SELECT FROM npd_tax_events e WHERE e.order_id=v.order_id AND e.status<>'confirmed'))
 );

CREATE VIEW payout_report_rows AS
 SELECT v.*,n.rate,n.buyer_inn,n.period AS npd_period,
       CASE WHEN n.order_id IS NOT NULL THEN n.period
            ELSE date_trunc('month',v.paid_at AT TIME ZONE 'Europe/Moscow')::date END AS report_period
 FROM payout_reportable_sales v JOIN payout_policy p ON p.singleton
 LEFT JOIN npd_tax_positions n ON n.item_id=v.item_id
 WHERE v.paid_at>=p.starts_at;

CREATE OR REPLACE FUNCTION payout_validate_allocation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT FROM payout_instructions i JOIN order_items line ON line.id=NEW.item_id
   JOIN payout_funding_groups c ON c.item_id=line.id AND c.free>=NEW.amount
   JOIN payout_candidates anchor ON anchor.item_id=i.item_id
   WHERE i.id=NEW.instruction_id AND c.seller_id=i.seller_id AND c.seller_agreement_id=anchor.seller_agreement_id
      AND c.mode=i.mode AND c.beneficiary_ref IS NOT DISTINCT FROM i.beneficiary_ref
      AND c.account=i.source_account AND c.bik=i.source_bik AND c.report_version=NEW.report_version
      AND (c.account_id,c.beneficiary_ref) IS NOT DISTINCT FROM (anchor.account_id,anchor.beneficiary_ref))
   THEN RAISE EXCEPTION 'Invalid payout allocation'; END IF;
 RETURN NEW;
END $$;

CREATE FUNCTION npd_year_income(seller uuid, today date) RETURNS numeric LANGUAGE sql STABLE AS $$
 SELECT coalesce(sum(i.line_total_kopecks-coalesce(t.refunded,0)),0)
 FROM order_items i JOIN orders o ON o.id=i.order_id LEFT JOIN npd_tax_positions t ON t.item_id=i.id
 WHERE i.seller_id=seller AND o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL
   AND NOT EXISTS(SELECT FROM business_orders b WHERE b.order_id=o.id AND b.is_test)
   AND NOT EXISTS(SELECT FROM cloudpayments_orders c WHERE c.order_id=o.id AND (c.is_test OR c.smoke))
   AND extract(year FROM coalesce(t.period,(o.paid_at AT TIME ZONE 'Europe/Moscow')::date))=extract(year FROM today)
$$;

CREATE FUNCTION npd_tax_limit() RETURNS bigint LANGUAGE sql STABLE AS $$
 SELECT least(240000000,coalesce((SELECT npd_annual_limit_kopecks FROM platform_fiscal_config LIMIT 1),240000000))
$$;

CREATE OR REPLACE FUNCTION payout_tax_problem(seller uuid) RETURNS text LANGUAGE sql STABLE AS $$
 WITH profile AS (SELECT * FROM seller_profiles WHERE user_id=seller),
 clock AS (SELECT (now() AT TIME ZONE 'Europe/Moscow')::date AS today),
 evidence AS (SELECT e.* FROM payout_npd_evidence e,profile p,clock WHERE e.seller_id=p.user_id AND e.inn=p.inn
     AND e.business_day=today ORDER BY e.id DESC LIMIT 1)
 SELECT CASE
 WHEN p.user_id IS NULL OR p.verified_at IS NULL OR p.legal_type='individual_free_only'
      THEN 'Для этого профиля денежные выплаты закрыты.'
 WHEN p.legal_type='ooo' AND p.tax_regime='npd' OR p.tax_regime='none'
      OR p.legal_type='self_employed_npd' AND p.tax_regime<>'npd'
      THEN 'Проверьте налоговый режим в профиле автора.'
 WHEN p.tax_regime<>'npd' THEN NULL
 WHEN p.npd_own_work_confirmed_at IS NULL THEN 'Подтвердите авторство решения.'
 WHEN NOT EXISTS(SELECT FROM taxpayer_checks t WHERE t.inn=p.inn AND t.check_kind='fns_npd' AND t.check_date=today AND t.status='npd_active')
      THEN 'Нужна положительная проверка НПД на сегодня.'
 WHEN e.id IS NULL THEN 'Нужны сведения о доходах автора вне площадки на сегодня.'
 WHEN e.outside_income+npd_year_income(seller,today)>npd_tax_limit()
      THEN 'Годовой лимит НПД исчерпан. Требуется сверка.'
 END FROM clock LEFT JOIN profile p ON true LEFT JOIN evidence e ON true
$$;

CREATE FUNCTION npd_capacity(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 WITH clock AS (SELECT (now() AT TIME ZONE 'Europe/Moscow')::date AS today)
 SELECT coalesce((SELECT e.outside_income+npd_year_income(seller,today)+additional+
    coalesce((SELECT sum(o.total_kopecks) FROM npd_orders n JOIN npd_pilots p ON p.id=n.pilot_id
      JOIN orders o ON o.id=n.order_id LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
      WHERE p.seller_id=seller AND o.status='pending' AND
         (c.order_id IS NULL OR c.expires_at>now() OR c.checked_at IS NOT NULL)),0)<=npd_tax_limit()
  FROM payout_npd_evidence e JOIN seller_profiles sp ON sp.user_id=e.seller_id AND sp.inn=e.inn
  WHERE e.seller_id=seller AND e.business_day=today ORDER BY e.id DESC LIMIT 1),false)
 FROM clock
$$;

CREATE TABLE npd_refund_dates (
 transaction_id text PRIMARY KEY REFERENCES cloudpayments_refunds,
 occurred_at timestamptz NOT NULL,
 evidence text NOT NULL CHECK(length(btrim(evidence)) BETWEEN 4 AND 160),
 actor uuid NOT NULL REFERENCES users
);
CREATE TRIGGER npd_refund_date_immutable BEFORE UPDATE OR DELETE ON npd_refund_dates
 FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE OR REPLACE VIEW marketplace_refund_operations AS
 SELECT f.order_id,'cloud:'||f.transaction_id AS operation,f.amount_kopecks,coalesce(f.occurred_at,d.occurred_at) AS occurred_at
 FROM cloudpayments_refunds f LEFT JOIN npd_refund_dates d USING(transaction_id)
 UNION ALL
 SELECT r.order_id,'bank:'||r.posting_id::text,r.amount_kopecks,p.booked_at
 FROM npd_bank_refunds r JOIN payout_bank_postings p ON p.id=r.posting_id;
