-- Agency services, never a bank escrow. Existing tasks and funds are untouched.
SET LOCAL lock_timeout='4s';
ALTER TABLE exchange_disputes ADD COLUMN resolution_basis text;
CREATE TABLE exchange_mandates(
 agreement_id uuid NOT NULL REFERENCES seller_agreements,
 reference text NOT NULL CHECK(length(trim(reference)) BETWEEN 3 AND 100),
 reviewer uuid NOT NULL REFERENCES users,
 registered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(agreement_id,reference)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_mandates FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
ALTER TABLE exchange_milestones ADD COLUMN accepted_by uuid REFERENCES users;
CREATE TABLE exchange_deliverables(
 milestone_id uuid PRIMARY KEY REFERENCES exchange_milestones,
 archive bytea NOT NULL CHECK(octet_length(archive) BETWEEN 1 AND 52428800)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_deliverables FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
ALTER TABLE mspos_control ADD COLUMN exchange_sdk boolean NOT NULL DEFAULT false;
ALTER TABLE exchange_settings
 ADD COLUMN invoice_enabled boolean NOT NULL DEFAULT true,
 ADD COLUMN card_enabled boolean NOT NULL DEFAULT false,
 ADD COLUMN card_limit_rub integer NOT NULL DEFAULT 50000 CHECK(card_limit_rub BETWEEN 500 AND 1000000),
 ADD COLUMN card_mandate text NOT NULL DEFAULT '',
 ADD COLUMN card_agreement text NOT NULL DEFAULT '' CHECK(length(card_agreement)<=100),
 ADD CHECK(NOT card_enabled OR (length(trim(card_agreement))>0 AND length(trim(card_mandate)) BETWEEN 3 AND 100));

CREATE TABLE exchange_card_orders(
 deal_id uuid PRIMARY KEY REFERENCES exchange_deals,
 agreement_id uuid NOT NULL REFERENCES seller_agreements,
 mandate text NOT NULL, FOREIGN KEY(agreement_id,mandate) REFERENCES exchange_mandates,
 terminal text NOT NULL CHECK(terminal<>''),
 amount bigint NOT NULL CHECK(amount BETWEEN 50000 AND 100000000),
 receipt jsonb NOT NULL CHECK(jsonb_typeof(receipt)='object'),
 created_at timestamptz NOT NULL DEFAULT now(),
 reviewed_by uuid REFERENCES users,
 reviewed_at timestamptz,
 requested_at timestamptz,
 pay_url text,
 checked_tx text UNIQUE,
 paid_tx text UNIQUE,
 paid_at timestamptz,
 refund_request uuid UNIQUE,
 refund_actor uuid REFERENCES users,
 refunded_tx text UNIQUE,
 refunded_at timestamptz,
 CHECK((paid_tx IS NULL)=(paid_at IS NULL)),
 CHECK(paid_tx IS NULL OR (checked_tx IS NOT NULL AND paid_tx=checked_tx)),
 CHECK((refunded_tx IS NULL)=(refunded_at IS NULL)),
 CHECK(refunded_tx IS NULL OR paid_tx IS NOT NULL)
);
CREATE INDEX exchange_card_recent ON exchange_card_orders(created_at DESC);
CREATE TABLE exchange_card_receipts(
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 deal_id uuid NOT NULL REFERENCES exchange_card_orders,
 phase text NOT NULL CHECK(phase IN ('prepay','offset','refund')),
 UNIQUE(deal_id,phase)
);
ALTER TABLE mspos_jobs ADD COLUMN exchange_receipt uuid UNIQUE REFERENCES exchange_card_receipts,
 DROP CONSTRAINT exactly_one_sale_source,
 ADD CONSTRAINT exactly_one_sale_source CHECK(num_nonnulls(order_id,subscription_job,fee_order,exchange_receipt)=1);
-- Deliberately keep the device's existing sale / IncomeReturn operation convention.
CREATE FUNCTION exchange_card_receipt(d uuid, phase_name text, k bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE r jsonb; item jsonb; job uuid; is_offset boolean := phase_name='offset';
BEGIN
 SELECT receipt INTO STRICT r FROM exchange_card_orders WHERE deal_id=d AND paid_tx IS NOT NULL AND k BETWEEN 1 AND amount;
 item:=r#>'{Items,0}';
 IF (item->>'AgentSign')::int IS DISTINCT FROM 64 OR item#>>'{PurveyorData,Inn}' IS NULL
 OR coalesce(item->>'object','') NOT IN ('3','4') OR item->>'method' IS DISTINCT FROM '1'
 OR jsonb_array_length(r->'Items')<>1 OR r->>'email' IS NULL
 THEN RAISE EXCEPTION 'invalid service receipt'; END IF;
 INSERT INTO exchange_card_receipts(deal_id,phase) VALUES(d,phase_name) RETURNING id INTO job;
 item:=item||jsonb_build_object('amount',k::numeric/100,'price',k::numeric/100,'method',CASE WHEN is_offset THEN 4 ELSE 1 END);
 r:=r||jsonb_build_object('Items',jsonb_build_array(item),'amounts',jsonb_build_object(
 'electronic',CASE WHEN is_offset THEN 0 ELSE k::numeric/100 END,
 'advancePayment',CASE WHEN is_offset THEN k::numeric/100 ELSE 0 END));
 INSERT INTO mspos_jobs(exchange_receipt,operation,kind,amount,body)
 VALUES(job,CASE WHEN phase_name='refund' THEN 'ex:'||job ELSE 'sale' END,
 CASE WHEN phase_name='refund' THEN 'IncomeReturn' ELSE 'Income' END,k,r);
END $$;

ALTER TABLE exchange_deals DROP CONSTRAINT exchange_deals_payment_hold_status_check,
 ADD CHECK(payment_hold_status IN ('pending_hold','held_in_escrow','b2b_invoice_issued','b2b_funded_nominal','released','split_dispute','refunded','agent_received','card_received')),
 ADD CHECK(payment_hold_status<>'card_received' OR settlement_channel='b2c_cloudpayments_54fz');
CREATE OR REPLACE FUNCTION apply_exchange_funding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.channel='agent_transfer' AND NOT EXISTS(SELECT FROM exchange_agent_matches WHERE deal_id=NEW.deal_id AND posting_id::text=NEW.reference)
 THEN RAISE EXCEPTION 'missing statement' USING ERRCODE='23514'; END IF;
 IF NEW.channel='b2c_cloudpayments_54fz' THEN
  IF NOT EXISTS(SELECT FROM exchange_card_orders WHERE deal_id=NEW.deal_id AND paid_tx=NEW.reference AND amount=NEW.amount_kopecks)
  THEN RAISE EXCEPTION 'missing acquiring evidence' USING ERRCODE='23514'; END IF;
  PERFORM exchange_card_receipt(NEW.deal_id,'prepay',NEW.amount_kopecks);
 END IF;
 UPDATE exchange_deals SET status='in_progress', updated_at=now(),
    payment_hold_status=CASE NEW.channel WHEN 'b2c_cloudpayments_54fz' THEN 'card_received'
     WHEN 'agent_transfer' THEN 'agent_received' ELSE 'b2b_funded_nominal' END
 WHERE id=NEW.deal_id AND status='awaiting_funding' AND settlement_channel=NEW.channel
   AND gross_kopecks=NEW.amount_kopecks AND payment_hold_status IN ('pending_hold','b2b_invoice_issued');
 IF NOT FOUND THEN RAISE EXCEPTION 'funding reconciliation mismatch' USING ERRCODE='23514'; END IF;
 UPDATE exchange_milestones SET status='in_progress' WHERE deal_id=NEW.deal_id AND position=1 AND status='pending';
 RETURN NEW;
END $$;

CREATE FUNCTION exchange_card_allocate() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE c exchange_card_orders;
BEGIN
 SELECT * INTO c FROM exchange_card_orders WHERE deal_id=NEW.deal_id;
 IF NOT FOUND THEN RETURN NEW; END IF;
 IF TG_OP='INSERT' THEN
  IF NEW.state<>'pending_review' THEN RAISE EXCEPTION 'review required'; END IF;
  IF NEW.executor_net+NEW.platform_fee>0 THEN
   PERFORM exchange_card_receipt(NEW.deal_id,'offset',NEW.executor_net+NEW.platform_fee);
  END IF;
 ELSE
  IF NOT EXISTS(SELECT FROM exchange_card_reports WHERE deal_id=c.deal_id)
    OR (NEW.state='confirmed' AND NEW.executor_net>0 AND NOT EXISTS(SELECT FROM exchange_agent_legs l JOIN exchange_agent_debits x ON x.leg_id=l.id WHERE l.deal_id=c.deal_id AND l.kind='author' AND l.amount=NEW.executor_net))
    OR (NEW.deal_id,NEW.buyer_refund,NEW.executor_net,NEW.platform_fee) IS DISTINCT FROM
     (OLD.deal_id,OLD.buyer_refund,OLD.executor_net,OLD.platform_fee)
    OR (NEW.buyer_refund>0 AND c.refunded_tx IS NULL)
    OR EXISTS(SELECT FROM exchange_card_receipts r JOIN mspos_jobs j ON j.exchange_receipt=r.id WHERE r.deal_id=c.deal_id AND j.ofd_at IS NULL)
  THEN RAISE EXCEPTION 'unfinished or altered card settlement'; END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_card_allocation BEFORE INSERT OR UPDATE ON exchange_settlement_queue
 FOR EACH ROW EXECUTE FUNCTION exchange_card_allocate();

CREATE TABLE exchange_card_reports(
 deal_id uuid PRIMARY KEY REFERENCES exchange_card_orders,
 reviewer uuid NOT NULL REFERENCES users,
 report_no text NOT NULL CHECK(length(trim(report_no)) BETWEEN 1 AND 100),
 register_no text NOT NULL CHECK(length(trim(register_no)) BETWEEN 1 AND 100),
 bank text NOT NULL, source_digest text NOT NULL,
 reviewed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_card_reports FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_card_receipts FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE FUNCTION settle_card(d uuid, actor uuid, report text, register_id text, provider text, digest text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE q exchange_settlement_queue; seller uuid; r payout_recipient_versions; supplier_inn text;
BEGIN
 SELECT * INTO q FROM exchange_settlement_queue WHERE deal_id=d AND state IN ('pending_review','submitted') FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT x.executor_id,c.receipt#>>'{Items,0,PurveyorData,Inn}' INTO seller,supplier_inn
 FROM exchange_deals x JOIN exchange_card_orders c ON c.deal_id=x.id
 WHERE x.id=d AND x.status='completed' AND actor NOT IN(x.executor_id,x.buyer_id)
 AND c.paid_tx IS NOT NULL AND (q.buyer_refund=0 OR c.refunded_tx IS NOT NULL)
 AND NOT EXISTS(SELECT FROM exchange_card_receipts rr LEFT JOIN mspos_jobs j ON j.exchange_receipt=rr.id
 WHERE rr.deal_id=d AND (j.ofd_at IS NULL OR j.proof IS NULL))
 AND (SELECT count(*) FROM exchange_card_receipts WHERE deal_id=d)=
 1+(q.buyer_refund>0)::int+(q.executor_net+q.platform_fee>0)::int;
 IF NOT FOUND THEN RETURN false; END IF;
 IF q.state='pending_review' THEN
  IF nullif(trim(report),'') IS NULL OR nullif(trim(register_id),'') IS NULL THEN RETURN false; END IF;
  IF q.executor_net>0 THEN
   PERFORM user_id FROM seller_profiles WHERE user_id=seller AND verified_at IS NOT NULL AND payout_state='ready'
     AND inn=supplier_inn AND tax_regime='usn_no_vat' AND legal_type IN ('ip','ooo') FOR UPDATE;
   IF NOT FOUND OR NOT commerce_allowed(seller,0) THEN RETURN false; END IF;
   SELECT * INTO r FROM payout_recipient_versions WHERE seller_id=seller ORDER BY id DESC LIMIT 1;
   IF NOT FOUND OR r.usable_after>now() OR r.inn IS DISTINCT FROM supplier_inn THEN RETURN false; END IF;
   INSERT INTO exchange_agent_legs(deal_id,kind,amount,inn,recipient_digest,recipient_version,reviewed_by)
    VALUES(d,'author',q.executor_net,r.inn,r.recipient_digest,r.id,actor);
  END IF;
  INSERT INTO exchange_card_reports(deal_id,reviewer,report_no,register_no,bank,source_digest)
   VALUES(d,actor,report,register_id,provider,digest);
  UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=d;
  IF q.executor_net>0 THEN RETURN true; END IF;
 ELSIF q.executor_net>0 THEN
  INSERT INTO exchange_agent_debits(leg_id,posting_id)
   SELECT l.id,m.id FROM exchange_agent_legs l JOIN exchange_card_reports a USING(deal_id)
   JOIN payout_bank_postings m ON m.bank=a.bank AND m.source_digest=a.source_digest AND m.document=l.id
   JOIN payout_bank_statements b ON b.id=m.statement_id AND b.bank_api
   WHERE l.deal_id=d AND l.kind='author' AND l.amount=q.executor_net AND m.amount=l.amount
   AND m.direction='debit' AND m.counterparty_digest=l.recipient_digest AND m.counterparty_inn=l.inn
   AND b.beneficiary='' AND m.beneficiary='' AND m.currency='RUB' AND m.reverses IS NULL AND m.booked_at<=now()
   AND (m.booked_at>=l.reviewed_at OR (m.bank='tochka' AND m.booked_at=date_trunc('day',l.reviewed_at,'Europe/Moscow')))
   AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest
     AND x.id<>m.id AND (x.reverses=m.operation OR x.document=m.document))
   AND NOT EXISTS(SELECT FROM payout_statement_matches WHERE posting_id=m.id) ON CONFLICT DO NOTHING;
  IF NOT FOUND THEN RETURN false; END IF;
 END IF;
 UPDATE exchange_settlement_queue SET state='confirmed',confirmed_at=clock_timestamp(),transfer_reference='card-'||d WHERE deal_id=d;
 RETURN true;
END $$;
