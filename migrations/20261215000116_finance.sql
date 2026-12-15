ALTER TABLE settlement_profiles DROP CONSTRAINT settlement_profiles_proposal_check,
 ADD CHECK(proposal IN ('none','tochka','cyclops','cloudpayments','sber','tbank'));

-- A bank credit is a single settlement, even if it covers hundreds of payments.
CREATE TABLE cp_batches(
 batch text PRIMARY KEY CHECK(batch ~ '^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$'),
 settled date NOT NULL, posting uuid UNIQUE NOT NULL REFERENCES payout_bank_postings,
 imported_by uuid NOT NULL REFERENCES users, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE cp_lines(
 operation text PRIMARY KEY CHECK(operation ~ '^[1-9][0-9]{0,29}$'),
 batch text NOT NULL REFERENCES cp_batches, sale uuid NOT NULL REFERENCES orders,
 gross bigint NOT NULL CHECK(gross<>0), acquiring bigint NOT NULL, net bigint NOT NULL CHECK(net=gross-acquiring),
 model text NOT NULL, income bigint, principal bigint,
 CHECK((income IS NULL)=(principal IS NULL)),
 CHECK(income IS NULL OR (income+principal=gross AND income BETWEEN least(0,gross) AND greatest(0,gross))));
CREATE UNIQUE INDEX cp_once ON cp_lines(sale) WHERE gross>0;
CREATE INDEX cp_batch_idx ON cp_lines(batch);
CREATE INDEX cp_sale_idx ON cp_lines(sale);
CREATE TABLE cp_tax_reviews(batch text PRIMARY KEY REFERENCES cp_batches,reviewer uuid NOT NULL REFERENCES users,
 income bigint NOT NULL, reviewed_at timestamptz NOT NULL DEFAULT now());
CREATE VIEW cp_summary AS
 SELECT b.batch,b.settled,b.posting,count(*) AS lines,sum(l.gross)::bigint gross,sum(l.acquiring)::bigint acquiring,
 sum(l.net)::bigint net,CASE WHEN bool_and(l.income IS NOT NULL) THEN sum(l.income)::bigint END income,
 CASE WHEN bool_and(l.principal IS NOT NULL) THEN sum(l.principal)::bigint END principal,
 bool_or(r.batch IS NOT NULL) reviewed
 FROM cp_batches b JOIN cp_lines l USING(batch) LEFT JOIN cp_tax_reviews r USING(batch)
 GROUP BY b.batch;
CREATE VIEW cp_expected AS
 SELECT o.id AS sale,o.external_payment_id AS operation,o.total_kopecks AS gross,i.sale_legal_model AS model,
 CASE i.sale_legal_model WHEN 'direct_platform' THEN o.total_kopecks
 WHEN 'agent' THEN CASE WHEN i.seller_agreement_id IS NOT NULL AND i.seller_net_kopecks+i.platform_fee_kopecks=o.total_kopecks THEN i.platform_fee_kopecks END END AS income
 FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id JOIN order_items i ON i.order_id=o.id
 WHERE o.provider='cloudpayments' AND o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL AND NOT p.is_test AND NOT p.smoke
 AND i.line_total_kopecks=o.total_kopecks AND NOT EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.id<>i.id)
 UNION ALL
 SELECT o.id,f.transaction_id,-f.amount_kopecks,i.sale_legal_model,
 CASE i.sale_legal_model WHEN 'direct_platform' THEN -f.amount_kopecks WHEN 'agent' THEN
 CASE WHEN a.amount_kopecks+d.amount_kopecks=-f.amount_kopecks THEN a.amount_kopecks END END
 FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id JOIN order_items i ON i.order_id=o.id JOIN cloudpayments_refunds f ON f.order_id=o.id
 LEFT JOIN ledger_entries a ON a.order_id=o.id AND a.idempotency_key='cloud-refund:'||f.transaction_id||':platform' AND a.user_id IS NULL
 LEFT JOIN ledger_entries d ON d.order_id=o.id AND d.idempotency_key='cloud-refund:'||f.transaction_id||':seller' AND d.user_id=i.seller_id
 WHERE o.provider='cloudpayments' AND o.paid_at IS NOT NULL AND NOT p.is_test AND NOT p.smoke
 AND NOT EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.id<>i.id);
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['cp_batches','cp_lines','cp_tax_reviews'] LOOP
 EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation()',t);
 END LOOP;
END $$;
CREATE FUNCTION finance_credit_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE p uuid;
BEGIN
 IF TG_TABLE_NAME='cp_batches' THEN p=NEW.posting; ELSE p=NEW.posting_id; END IF;
 PERFORM 1 FROM payout_bank_postings WHERE id=p FOR UPDATE;
 IF EXISTS(SELECT FROM cp_batches WHERE posting=p) OR EXISTS(SELECT FROM exchange_agent_matches WHERE posting_id=p)
 THEN RAISE EXCEPTION 'Duplicate credit' USING ERRCODE='23505'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER prevent_cross_use BEFORE INSERT ON cp_batches FOR EACH ROW EXECUTE FUNCTION finance_credit_guard();
CREATE TRIGGER prevent_cross_use BEFORE INSERT ON exchange_agent_matches FOR EACH ROW EXECUTE FUNCTION finance_credit_guard();

CREATE TABLE seller_pay_schedule(
 seller uuid PRIMARY KEY REFERENCES seller_profiles(user_id),
 cadence text NOT NULL CHECK(cadence IN ('manual','weekly','monthly')),
 changed_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE seller_pay_requests(
 id uuid PRIMARY KEY, seller uuid NOT NULL REFERENCES seller_profiles(user_id),
 anchor_id uuid NOT NULL REFERENCES orders, amount bigint NOT NULL CHECK(amount>0),
 cadence text NOT NULL CHECK(cadence IN ('manual','weekly','monthly','quarterly')),
 period date NOT NULL DEFAULT (now() AT TIME ZONE 'Europe/Moscow')::date,
 requested_at timestamptz NOT NULL DEFAULT now(),
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','cancelled','reserved','review')),
 next_attempt timestamptz NOT NULL DEFAULT now(),recipient_version uuid NOT NULL REFERENCES payout_recipient_versions,
 automatic boolean NOT NULL DEFAULT false, instruction uuid UNIQUE REFERENCES payout_instructions, CHECK((state='reserved')=(instruction IS NOT NULL)));
CREATE UNIQUE INDEX one_pay_request ON seller_pay_requests(seller) WHERE state IN ('queued','review');
CREATE UNIQUE INDEX once_per_cycle ON seller_pay_requests(seller,cadence,period) WHERE cadence<>'manual';
CREATE INDEX request_history ON seller_pay_requests(seller,requested_at DESC);
CREATE INDEX due_requests ON seller_pay_requests(next_attempt) WHERE state='queued';
CREATE VIEW seller_pay_options AS
 SELECT DISTINCT ON (g.seller_id,g.seller_agreement_id,g.bik,g.account)
 g.seller_id,g.order_id,g.preferred_bank,g.group_free::bigint amount,k.id recipient,
 CASE WHEN s.tax_regime<>'npd' THEN p.min_business WHEN g.preferred_bank='tochka' THEN p.min_npd_tochka
 WHEN g.preferred_bank='tbank' THEN p.min_npd_tbank END AS minimum
 FROM payout_funding_groups g JOIN seller_profiles s ON s.user_id=g.seller_id
 JOIN payout_policy p ON p.singleton
 JOIN LATERAL(SELECT id,inn,usable_after FROM payout_recipient_versions WHERE seller_id=s.user_id ORDER BY id DESC LIMIT 1) k
 ON k.inn=s.inn AND k.usable_after<=now()
 WHERE g.mode='operating' AND s.verified_at IS NOT NULL AND s.payout_state='ready'
 AND NOT payout_seller_blocked(s.user_id) AND payout_tax_problem(s.user_id) IS NULL
 ORDER BY g.seller_id,g.seller_agreement_id,g.bik,g.account,g.paid_at,g.item_id;

-- Settlement of ordinary agent sales by card needs a verified tax split, matching
-- merchant settlement account, receipts and a confirmed bank credit. NPD keeps
-- its independent tax evidence and pilot rules.
CREATE VIEW cp_release AS
 SELECT l.sale,p.bank,(p.accounts->p.bank->>'bik') bik,(p.accounts->p.bank->>'account') account
 FROM cp_lines l JOIN cp_batches b USING(batch) JOIN cp_tax_reviews t USING(batch)
 JOIN payout_bank_postings m ON m.id=b.posting JOIN payout_bank_statements st ON st.id=m.statement_id AND st.bank_api
 JOIN (SELECT s.entity,s.bank,f.accounts FROM settlement_bindings s JOIN settlement_profiles f USING(revision) WHERE s.scope='market') p
 ON p.entity=l.sale AND p.bank=m.bank
 AND m.source_digest=encode(sha256(convert_to('bank-account-v1/'||(p.accounts->p.bank->>'bik')||'/'||(p.accounts->p.bank->>'account'),'UTF8')),'hex')
 WHERE l.gross>0 AND l.model='agent' AND l.income IS NOT NULL
 AND EXISTS(SELECT FROM cloudkassir_receipts r WHERE r.order_id=l.sale AND r.kind='Income' AND r.confirmed_at IS NOT NULL)
 AND NOT EXISTS(SELECT FROM cloudpayments_refunds f WHERE f.order_id=l.sale AND NOT EXISTS(
 SELECT FROM cp_lines x JOIN cp_tax_reviews tx USING(batch) JOIN cloudkassir_receipts rc ON rc.order_id=x.sale
 JOIN cp_batches fb ON fb.batch=x.batch JOIN payout_bank_postings fm ON fm.id=fb.posting
 AND fm.bank=m.bank AND fm.source_digest=m.source_digest
 AND NOT EXISTS(SELECT FROM payout_bank_postings rr WHERE rr.bank=fm.bank AND rr.source_digest=fm.source_digest AND rr.reverses=fm.operation)
 WHERE rc.refund_transaction_id=x.operation AND rc.confirmed_at IS NOT NULL
 AND x.sale=l.sale AND x.operation=f.transaction_id AND x.gross=-f.amount_kopecks))
 AND NOT EXISTS(SELECT FROM payout_bank_postings rev WHERE rev.bank=m.bank AND rev.source_digest=m.source_digest AND rev.reverses=m.operation);
CREATE OR REPLACE VIEW payout_candidates AS
 SELECT v.*,r.mode,r.preferred_bank,r.account_id,r.beneficiary_ref,
 coalesce(n.source_bik,cp.bik,b.billing_snapshot#>>'{bank,bik}') AS bik,
 coalesce(n.source_account,cp.account,b.billing_snapshot#>>'{bank,account}') AS account,
 ri.report_version,v.remaining-coalesce(t.booked,0)-coalesce(t.sent,0) AS free
 FROM payout_sale_balances v JOIN payout_order_routes r USING(order_id)
 LEFT JOIN cp_release cp ON cp.sale=v.order_id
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
        AND ((v.source='bank_invoice' AND NOT b.is_test) OR (v.source='cloudpayments' AND r.mode='operating' AND cp.bank=r.preferred_bank))
        AND (r.mode='operating' OR EXISTS(SELECT FROM payout_nominal_credits c WHERE c.order_id=v.order_id AND c.account_id=r.account_id AND c.beneficiary_ref=r.beneficiary_ref)))
    OR (n.order_id IS NOT NULL AND sp.tax_regime='npd' AND sp.legal_type IN ('ip','self_employed_npd')
        AND r.mode='operating' AND EXISTS(SELECT FROM npd_settlement_items x WHERE x.order_id=v.order_id)
        AND EXISTS(SELECT FROM payout_reportable_sales x JOIN npd_tax_positions t ON t.item_id=x.item_id
             WHERE x.item_id=v.item_id AND x.gross_refund=ri.refunded AND x.line_total_kopecks=ri.gross
             AND x.fee_after_refund=ri.fee AND t.period=ri.npd_tax_period AND t.rate=ri.npd_rate
             AND t.buyer_inn IS NOT DISTINCT FROM ri.npd_buyer_inn)
        AND NOT EXISTS(SELECT FROM npd_tax_events e WHERE e.order_id=v.order_id AND e.status<>'confirmed'))
 );

