-- Existing balances are estimates until the first dated bank statement.
ALTER TABLE elba_bank_updates ADD COLUMN revision bigint NOT NULL DEFAULT 1;
ALTER TABLE payout_npd_requests DROP CONSTRAINT payout_npd_requests_state_check;
ALTER TABLE payout_npd_requests ADD CHECK(state IN ('queued','active','inactive','expired','error'));

ALTER TABLE payout_beneficiaries DROP CONSTRAINT payout_beneficiaries_pkey;
ALTER TABLE payout_beneficiaries ADD COLUMN version bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY;
CREATE INDEX ON payout_beneficiaries(account_id,seller_id,version DESC);

CREATE TABLE payout_bank_statements(
 id uuid PRIMARY KEY DEFAULT uuidv7(), bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 source_digest text NOT NULL, beneficiary text NOT NULL, reference text NOT NULL,
 as_of timestamptz NOT NULL, closing bigint NOT NULL CHECK(closing>=0),
 digest text NOT NULL, actor uuid NOT NULL REFERENCES users, imported_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(bank,source_digest,beneficiary,reference), UNIQUE(bank,source_digest,beneficiary,as_of)
);
CREATE TABLE payout_bank_postings(
 id uuid PRIMARY KEY DEFAULT uuidv7(), statement_id uuid NOT NULL REFERENCES payout_bank_statements,
 bank text NOT NULL, source_digest text NOT NULL, beneficiary text NOT NULL,
 operation text NOT NULL, booked_at timestamptz NOT NULL, direction text NOT NULL CHECK(direction IN ('debit','credit')),
 currency text NOT NULL CHECK(currency='RUB'), amount bigint NOT NULL CHECK(amount>0), counterparty_digest text NOT NULL,
 document uuid, reverses text, UNIQUE(bank,source_digest,operation)
);
CREATE INDEX ON payout_bank_postings(bank,source_digest,booked_at);
CREATE TABLE payout_archives(instruction_id uuid PRIMARY KEY REFERENCES payout_exports, ciphertext bytea NOT NULL);
CREATE TABLE payout_bank_results(instruction_id uuid PRIMARY KEY REFERENCES payout_bank_attempts,
 recorded_at timestamptz NOT NULL DEFAULT now(), outcome text NOT NULL);
ALTER TABLE payout_statement_matches DROP CONSTRAINT payout_statement_matches_instruction_id_kind_key;
CREATE UNIQUE INDEX payout_single_debit ON payout_statement_matches(instruction_id) WHERE kind='executed';
ALTER TABLE payout_statement_matches ADD COLUMN posting_id uuid UNIQUE REFERENCES payout_bank_postings;
ALTER TABLE payout_statement_matches ADD COLUMN matched_amount bigint CHECK(matched_amount>0);
CREATE TABLE payout_incidents(id uuid PRIMARY KEY DEFAULT uuidv7(),instruction_id uuid NOT NULL REFERENCES payout_instructions,
 operation text NOT NULL,reason text NOT NULL,created_at timestamptz NOT NULL DEFAULT now(), UNIQUE(instruction_id,operation));
-- Historical rejections following external transmission must retain the reserve.
INSERT INTO payout_instruction_events(instruction_id,kind,evidence,actor)
 SELECT s.id,'unknown','Исторический отказ требует сверки с банком',s.reserved_by FROM payout_instruction_status s
 WHERE s.state='rejected';

CREATE TABLE payout_report_versions(id uuid PRIMARY KEY DEFAULT uuidv7(),
 report_id uuid NOT NULL REFERENCES monthly_agent_reports,revision integer NOT NULL CHECK(revision>0),
 published_at timestamptz NOT NULL DEFAULT now(),auto_accept_at timestamptz,
 publisher uuid NOT NULL REFERENCES users,UNIQUE(report_id,revision));
CREATE TABLE payout_report_items(report_version uuid NOT NULL REFERENCES payout_report_versions,
 item_id uuid NOT NULL REFERENCES order_items, amount bigint NOT NULL,
 PRIMARY KEY(report_version,item_id));
CREATE TABLE payout_report_decisions(report_version uuid PRIMARY KEY REFERENCES payout_report_versions,
 actor uuid NOT NULL REFERENCES users,decision text NOT NULL CHECK(decision IN ('accepted','objected')), note text NOT NULL,
 recorded_at timestamptz NOT NULL DEFAULT now());
CREATE VIEW current_payout_reports AS SELECT v.*,r.seller_id,r.report_month,d.note,
 coalesce(d.decision,CASE WHEN v.auto_accept_at<=now() THEN 'accepted' ELSE 'published' END) AS state
 FROM (SELECT DISTINCT ON(report_id) * FROM payout_report_versions ORDER BY report_id,revision DESC) v
 JOIN monthly_agent_reports r ON r.id=v.report_id LEFT JOIN payout_report_decisions d ON d.report_version=v.id;

CREATE TABLE payout_allocations(instruction_id uuid NOT NULL REFERENCES payout_instructions,
 item_id uuid NOT NULL REFERENCES order_items,amount bigint NOT NULL CHECK(amount>0),
 report_version uuid REFERENCES payout_report_versions, PRIMARY KEY(instruction_id,item_id));
INSERT INTO payout_allocations SELECT id,item_id,amount,NULL FROM payout_instructions;
CREATE INDEX ON payout_allocations(item_id);
CREATE VIEW payout_item_commitments AS
 SELECT a.*,s.state,s.order_id AS anchor_order,
 coalesce((SELECT sum(coalesce(m.matched_amount,s.amount)) FROM payout_statement_matches m
   WHERE m.instruction_id=s.id AND m.kind='returned'),0) AS total_returned,
 coalesce(sum(a.amount) OVER(PARTITION BY a.instruction_id ORDER BY a.item_id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING),0) AS preceding
 FROM payout_allocations a JOIN payout_instruction_status s ON s.id=a.instruction_id;
CREATE VIEW payout_item_totals AS SELECT item_id,
 coalesce(sum(amount) FILTER(WHERE state IN ('reserved','exported','submitted','unknown')),0)::bigint AS booked,
 coalesce(sum(amount-least(amount,greatest(0,total_returned-preceding))) FILTER(WHERE state='executed'),0)::bigint AS sent
 FROM payout_item_commitments GROUP BY item_id;

-- Refund posting and an outgoing reservation/dispatch serialize on the same seller.
CREATE FUNCTION payout_lock_refund_seller() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM user_id FROM seller_profiles WHERE user_id=NEW.user_id FOR UPDATE;
 RETURN NEW;
END $$;
CREATE TRIGGER payout_refund_lock BEFORE INSERT ON ledger_entries FOR EACH ROW
 WHEN (NEW.entry_type='refund_debit' AND NEW.user_id IS NOT NULL) EXECUTE FUNCTION payout_lock_refund_seller();

CREATE TABLE payout_calendar(day date PRIMARY KEY, working boolean NOT NULL);
-- Five-day federal calendar. Government orders 1466 (2026) and 1187 (2027).
INSERT INTO payout_calendar SELECT d::date,
 (extract(isodow from d)<6 OR d::date='2027-02-20')
 AND NOT (extract(month from d)=1 AND extract(day from d)<=8)
 AND to_char(d,'MM-DD') NOT IN ('02-23','03-08','05-01','05-09','06-12','11-04')
 AND d::date NOT IN ('2026-01-09','2026-03-09','2026-05-11','2026-12-31','2027-02-22','2027-05-03','2027-05-10','2027-06-14','2027-11-05','2027-12-31')
 FROM generate_series(timestamp '2026-01-01',timestamp '2027-12-31',interval '1 day') d;

DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['payout_bank_statements','payout_bank_postings','payout_archives','payout_bank_results','payout_incidents','payout_report_versions','payout_report_decisions','payout_report_items','payout_allocations'] LOOP
 EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation()',t);
 END LOOP;
END $$;

CREATE VIEW payout_candidates AS
 SELECT v.*,r.mode,r.preferred_bank,r.account_id,r.beneficiary_ref,
 b.billing_snapshot#>>'{bank,bik}' AS bik,b.billing_snapshot#>>'{bank,account}' AS account,
 ri.report_version,v.remaining-coalesce(t.booked,0)-coalesce(t.sent,0) AS free
 FROM payout_sale_balances v JOIN payout_order_routes r USING(order_id)
 JOIN business_orders b USING(order_id) JOIN payout_policy policy ON policy.singleton
 JOIN payout_report_items ri ON ri.item_id=v.item_id AND ri.amount=v.remaining
 JOIN current_payout_reports rep ON rep.id=ri.report_version AND rep.seller_id=v.seller_id AND rep.state='accepted'
 LEFT JOIN payout_item_totals t ON t.item_id=v.item_id
 WHERE v.check_state='matched' AND v.source='bank_invoice' AND v.sale_legal_model='agent'
 AND v.available_after<=now() AND v.paid_at>=policy.starts_at AND NOT b.is_test
 AND (r.mode='operating' OR EXISTS(SELECT FROM payout_nominal_credits c WHERE c.order_id=v.order_id AND c.account_id=r.account_id AND c.beneficiary_ref=r.beneficiary_ref));

CREATE FUNCTION payout_seller_blocked(seller uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT EXISTS(SELECT FROM payout_sale_balances v JOIN orders o ON o.id=v.order_id
 JOIN payout_policy p ON p.singleton LEFT JOIN payout_item_totals t ON t.item_id=v.item_id
 WHERE v.seller_id=seller AND v.paid_at>=p.starts_at AND
 (v.check_state<>'matched' OR NOT EXISTS(SELECT FROM payout_order_routes r WHERE r.order_id=v.order_id)
 OR (o.status='refunded' AND v.remaining<>0) OR v.remaining<coalesce(t.booked,0)+coalesce(t.sent,0)))
$$;

-- Publication freezes the set and amounts of individual sales.
CREATE VIEW payout_funding_groups AS
 SELECT c.*,sum(free) OVER(PARTITION BY seller_id,seller_agreement_id,mode,bik,account,account_id,beneficiary_ref) AS group_free
 FROM payout_candidates c WHERE free>0;

CREATE FUNCTION payout_lock_refund_request() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM sp.user_id FROM seller_profiles sp JOIN order_items i ON i.seller_id=sp.user_id
 WHERE i.order_id=NEW.order_id ORDER BY sp.user_id FOR UPDATE OF sp;
 RETURN NEW;
END $$;
CREATE TRIGGER payout_refund_request_lock BEFORE INSERT OR UPDATE OF status ON cloudpayments_refund_requests
 FOR EACH ROW EXECUTE FUNCTION payout_lock_refund_request();

CREATE VIEW payout_reportable_sales AS
 SELECT v.*,coalesce(ref.gross_refund,0) AS gross_refund, v.platform_fee_kopecks-coalesce(ref.gross_refund,0)
      +(v.seller_net_kopecks-v.remaining) AS fee_after_refund
 FROM payout_sale_balances v LEFT JOIN LATERAL
 (SELECT sum(amount_kopecks)::bigint AS gross_refund FROM cloudpayments_refunds WHERE order_id=v.order_id) ref ON true
 WHERE v.sale_legal_model='agent' AND v.check_state='matched'
 AND coalesce(ref.gross_refund,0) BETWEEN v.seller_net_kopecks-v.remaining AND v.line_total_kopecks
 AND v.remaining>=0;
ALTER TABLE payout_report_items ADD COLUMN gross bigint NOT NULL, ADD COLUMN refunded bigint NOT NULL,
 ADD COLUMN fee bigint NOT NULL, ADD CHECK(gross-refunded-fee=amount);

CREATE FUNCTION payout_flag_late_debit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO payout_incidents(instruction_id,operation,reason)
 SELECT i.id,NEW.operation,'Движение банка требует проверки состояния или реквизитов распоряжения'
 FROM payout_instruction_status i WHERE i.id=NEW.document AND i.bank=NEW.bank AND i.source_digest=NEW.source_digest
 AND (i.state IN ('canceled','rejected','returned','reserved','executed') OR i.amount<>NEW.amount
 OR i.recipient_digest<>NEW.counterparty_digest OR coalesce(i.beneficiary_ref,'')<>NEW.beneficiary)
 AND NOT EXISTS(SELECT FROM payout_statement_matches m WHERE m.instruction_id=i.id AND m.operation=NEW.operation)
 ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER payout_flag_unexpected AFTER INSERT ON payout_bank_postings FOR EACH ROW
 WHEN (NEW.document IS NOT NULL AND NEW.direction='debit') EXECUTE FUNCTION payout_flag_late_debit();

ALTER TABLE order_items ADD UNIQUE(id,order_id,seller_id);
ALTER TABLE payout_instructions ADD FOREIGN KEY(item_id,order_id,seller_id)
 REFERENCES order_items(id,order_id,seller_id) NOT VALID;
CREATE FUNCTION payout_validate_allocation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT FROM payout_instructions i JOIN order_items anchor ON anchor.id=i.item_id
   JOIN order_items line ON line.id=NEW.item_id AND line.seller_id=i.seller_id AND line.seller_agreement_id=anchor.seller_agreement_id
   JOIN payout_order_routes r ON r.order_id=line.order_id AND r.mode=i.mode AND r.beneficiary_ref IS NOT DISTINCT FROM i.beneficiary_ref
   JOIN business_orders b ON b.order_id=r.order_id AND b.billing_snapshot#>>'{bank,account}'=i.source_account AND b.billing_snapshot#>>'{bank,bik}'=i.source_bik
   JOIN payout_report_items ri ON ri.report_version=NEW.report_version AND ri.item_id=line.id
   JOIN current_payout_reports rep ON rep.id=ri.report_version AND rep.seller_id=i.seller_id AND rep.state='accepted'
   WHERE i.id=NEW.instruction_id) THEN RAISE EXCEPTION 'Invalid payout allocation'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER payout_validate_allocation BEFORE INSERT ON payout_allocations FOR EACH ROW EXECUTE FUNCTION payout_validate_allocation();

CREATE FUNCTION payout_validate_nominal_route() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT FROM order_items i JOIN payout_beneficiaries b ON b.seller_id=i.seller_id
   WHERE i.order_id=NEW.order_id AND b.account_id=NEW.account_id AND b.bank_reference=NEW.beneficiary_ref)
   OR EXISTS(SELECT FROM order_items i WHERE i.order_id=NEW.order_id AND NOT EXISTS
    (SELECT FROM payout_beneficiaries b WHERE b.account_id=NEW.account_id AND b.bank_reference=NEW.beneficiary_ref AND b.seller_id=i.seller_id))
 THEN RAISE EXCEPTION 'Invalid beneficiary for order'; END IF;
 RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER payout_validate_nominal_route AFTER INSERT ON payout_order_routes
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN(NEW.mode='nominal') EXECUTE FUNCTION payout_validate_nominal_route();

-- Registering a new bank reference does not silently move a seller's checkout.
CREATE TABLE payout_selected_beneficiaries(
 account_id uuid NOT NULL, seller_id uuid NOT NULL, bank_reference text NOT NULL,
 PRIMARY KEY(account_id,seller_id),FOREIGN KEY(account_id,bank_reference) REFERENCES payout_beneficiaries(account_id,bank_reference));
INSERT INTO payout_selected_beneficiaries
 SELECT DISTINCT ON(b.account_id,b.seller_id) b.account_id,b.seller_id,b.bank_reference FROM payout_beneficiaries b
 JOIN payout_policy p ON p.nominal_account=b.account_id ORDER BY b.account_id,b.seller_id,b.version DESC;
