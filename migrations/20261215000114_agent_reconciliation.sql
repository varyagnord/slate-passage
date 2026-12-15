ALTER TABLE exchange_agent_invoices ADD COLUMN payment_ref uuid NOT NULL UNIQUE DEFAULT gen_random_uuid();
ALTER TABLE exchange_agent_matches ADD COLUMN via_api boolean NOT NULL DEFAULT false;
ALTER TABLE payout_statement_sync ADD COLUMN intraday boolean NOT NULL DEFAULT false;
CREATE INDEX agent_document_lookup ON payout_bank_postings(bank,source_digest,document) WHERE document IS NOT NULL;
CREATE INDEX agent_reverse_lookup ON payout_bank_postings(bank,source_digest,reverses) WHERE reverses IS NOT NULL;
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_agent_matches FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_agent_invoices FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE OR REPLACE FUNCTION match_agent_transfer() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE amt bigint; at_bank timestamptz;
BEGIN
 SELECT m.amount,m.booked_at INTO amt,at_bank
 FROM exchange_agent_invoices i JOIN exchange_deals d ON d.id=i.deal_id
 JOIN payout_bank_postings m ON m.id=NEW.posting_id
 JOIN payout_bank_statements b ON b.id=m.statement_id
 WHERE i.deal_id=NEW.deal_id AND d.settlement_channel='agent_transfer' AND d.status='awaiting_funding'
 AND d.payment_hold_status='b2b_invoice_issued' AND m.document IN (i.deal_id,i.payment_ref)
 AND (NOT NEW.via_api OR (b.bank_api AND m.document=i.payment_ref AND commerce_allowed(d.executor_id,0)
 AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest
 AND x.document=m.document AND x.id<>m.id AND x.direction='credit')))
 AND m.bank=i.bank AND m.source_digest=i.account_digest AND m.beneficiary='' AND b.beneficiary=''
 AND m.counterparty_inn=i.buyer_inn AND m.counterparty_digest IS NOT NULL AND m.currency='RUB'
 AND m.amount=i.amount AND m.amount=d.gross_kopecks AND m.direction='credit' AND m.reverses IS NULL
 AND m.booked_at<=now() AND (m.booked_at>=i.issued_at OR
 (m.bank='tochka' AND b.bank_api AND m.document=i.payment_ref AND
 m.booked_at=date_trunc('day',i.issued_at,'Europe/Moscow')))
 AND NOT EXISTS(SELECT FROM payout_bank_postings p WHERE p.bank=m.bank AND p.source_digest=m.source_digest AND p.reverses=m.operation)
 AND NOT EXISTS(SELECT FROM payout_statement_matches WHERE posting_id=m.id)
 FOR UPDATE OF d,m;
 IF NOT FOUND THEN RAISE EXCEPTION 'agent transfer mismatch' USING ERRCODE='23514'; END IF;
 INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency,confirmed_at)
 VALUES(NEW.deal_id,'agent_transfer',NEW.posting_id::text,amt,'RUB',at_bank);
 RETURN NEW;
END $$;
-- A committed review fixes each leg, including the original account for refunds.
CREATE TABLE exchange_agent_legs(
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 deal_id uuid NOT NULL REFERENCES exchange_settlement_queue,
 kind text NOT NULL CHECK(kind IN ('author','refund')),
 amount bigint NOT NULL CHECK(amount>0),
 inn text NOT NULL, recipient_digest text NOT NULL,
 recipient_version uuid REFERENCES payout_recipient_versions,
 reviewed_by uuid NOT NULL REFERENCES users, reviewed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 UNIQUE(deal_id,kind), CHECK((kind='author')=(recipient_version IS NOT NULL))
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_agent_legs FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TABLE exchange_agent_debits(
 leg_id uuid PRIMARY KEY REFERENCES exchange_agent_legs,
 posting_id uuid NOT NULL UNIQUE REFERENCES payout_bank_postings,
 checked_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_agent_debits FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

-- Preserve booked history; flag subsequent conflicting entries for review.
CREATE VIEW exchange_agent_alerts AS
 WITH evidence AS (
   SELECT a.deal_id,a.posting_id FROM exchange_agent_matches a WHERE a.via_api
   UNION ALL SELECT l.deal_id,x.posting_id FROM exchange_agent_debits x JOIN exchange_agent_legs l ON x.leg_id=l.id
 )
 SELECT DISTINCT e.deal_id FROM evidence e JOIN payout_bank_postings m ON m.id=e.posting_id
 WHERE EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest
 AND x.id<>m.id AND (x.reverses=m.operation OR x.document=m.document));

CREATE FUNCTION prepare_agent_legs(deal uuid, reviewer uuid) RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE q exchange_settlement_queue; seller uuid; r payout_recipient_versions;
BEGIN
 SELECT * INTO q FROM exchange_settlement_queue WHERE deal_id=deal AND state='pending_review' FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT d.executor_id INTO seller FROM exchange_deals d
 JOIN exchange_agent_matches a ON a.deal_id=d.id JOIN payout_bank_postings m ON m.id=a.posting_id
 WHERE d.id=deal AND d.status='completed' AND d.executor_id<>reviewer AND NOT EXISTS(SELECT FROM exchange_agent_alerts WHERE deal_id=deal) AND NOT EXISTS(SELECT FROM payout_bank_postings x
 WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation);
 IF NOT FOUND THEN RETURN false; END IF;
 IF q.executor_net>0 THEN
  PERFORM user_id FROM seller_profiles WHERE user_id=seller AND verified_at IS NOT NULL AND payout_state='ready' FOR UPDATE;
  IF NOT FOUND OR NOT commerce_allowed(seller,0) THEN RETURN false; END IF;
  SELECT * INTO r FROM payout_recipient_versions WHERE seller_id=seller ORDER BY id DESC LIMIT 1;
  IF NOT FOUND OR r.usable_after>now() OR r.inn IS DISTINCT FROM (SELECT inn FROM seller_profiles WHERE user_id=seller) THEN RETURN false; END IF;
  INSERT INTO exchange_agent_legs(deal_id,kind,amount,inn,recipient_digest,recipient_version,reviewed_by)
    VALUES(deal,'author',q.executor_net,r.inn,r.recipient_digest,r.id,reviewer);
 END IF;
 IF q.buyer_refund>0 THEN
  INSERT INTO exchange_agent_legs(deal_id,kind,amount,inn,recipient_digest,reviewed_by)
   SELECT deal,'refund',q.buyer_refund,i.buyer_inn,m.counterparty_digest,reviewer FROM exchange_agent_invoices i
   JOIN exchange_agent_matches a USING(deal_id) JOIN payout_bank_postings m ON m.id=a.posting_id WHERE i.deal_id=deal;
 END IF;
 IF q.buyer_refund+q.executor_net=0 THEN RETURN false; END IF;
 UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=deal;
 RETURN true;
END $$;

CREATE VIEW agent_bank_candidates AS
 SELECT i.deal_id,m.id AS posting_id,m.document,m.direction,m.amount,m.counterparty_digest,m.counterparty_inn
 FROM exchange_agent_invoices i JOIN payout_bank_postings m ON m.bank=i.bank AND m.source_digest=i.account_digest
 JOIN payout_bank_statements b ON b.id=m.statement_id AND b.bank_api
 WHERE b.beneficiary='' AND m.beneficiary='' AND m.currency='RUB' AND m.reverses IS NULL AND m.booked_at<=now()
 AND m.counterparty_digest IS NOT NULL AND m.document IS NOT NULL
 AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest AND x.reverses=m.operation)
 AND NOT EXISTS(SELECT FROM payout_bank_postings x WHERE x.bank=m.bank AND x.source_digest=m.source_digest
 AND x.document=m.document AND x.id<>m.id AND x.direction=m.direction)
 AND NOT EXISTS(SELECT FROM payout_statement_matches WHERE posting_id=m.id);

CREATE FUNCTION reconcile_agent_bank(provider text, source_hash text, service_actor uuid) RETURNS integer LANGUAGE plpgsql AS $$
DECLARE item record; changed integer:=0;
BEGIN
 FOR item IN SELECT i.deal_id,c.posting_id FROM exchange_agent_invoices i JOIN exchange_deals d ON i.deal_id=d.id
 JOIN agent_bank_candidates c ON c.deal_id=i.deal_id AND c.document=i.payment_ref AND c.direction='credit'
 WHERE i.bank=provider AND i.account_digest=source_hash AND d.status='awaiting_funding'
 AND c.amount=i.amount AND c.counterparty_inn=i.buyer_inn AND commerce_allowed(d.executor_id,0)
 ORDER BY d.id LIMIT 100 FOR UPDATE OF d SKIP LOCKED LOOP
  BEGIN
   INSERT INTO exchange_agent_matches(deal_id,posting_id,actor,via_api) VALUES(item.deal_id,item.posting_id,service_actor,true);
   changed:=changed+1;
  EXCEPTION WHEN check_violation OR unique_violation THEN CONTINUE;
  END;
 END LOOP;
 FOR item IN SELECT q.deal_id FROM exchange_settlement_queue q JOIN exchange_agent_invoices i USING(deal_id)
 WHERE q.state='submitted' AND i.bank=provider AND i.account_digest=source_hash ORDER BY q.deal_id FOR UPDATE OF q SKIP LOCKED LOOP
  INSERT INTO exchange_agent_debits(leg_id,posting_id)
   SELECT l.id,c.posting_id FROM exchange_agent_legs l JOIN agent_bank_candidates c
   ON c.deal_id=l.deal_id AND c.document=l.id AND c.direction='debit' AND c.amount=l.amount
   AND c.counterparty_digest=l.recipient_digest AND c.counterparty_inn=l.inn
   JOIN payout_bank_postings m ON m.id=c.posting_id
   WHERE l.deal_id=item.deal_id AND (m.booked_at>=l.reviewed_at OR (m.bank='tochka'
   AND m.booked_at=date_trunc('day',l.reviewed_at,'Europe/Moscow'))) ON CONFLICT DO NOTHING;
  UPDATE exchange_settlement_queue q SET state='confirmed',confirmed_at=clock_timestamp(),transfer_reference='bank-'||q.deal_id
  WHERE q.deal_id=item.deal_id AND NOT EXISTS(SELECT FROM exchange_agent_alerts a WHERE a.deal_id=q.deal_id) AND q.executor_net+q.buyer_refund=(
    SELECT sum(l.amount) FROM exchange_agent_legs l JOIN exchange_agent_debits x ON x.leg_id=l.id
    JOIN agent_bank_candidates c ON c.deal_id=l.deal_id AND c.posting_id=x.posting_id WHERE l.deal_id=q.deal_id);
  IF FOUND THEN changed:=changed+1; END IF;
 END LOOP;
 RETURN changed;
END $$;

-- Never resubmit automatically after an ambiguous response.
CREATE TABLE exchange_agent_drafts(
 leg_id uuid PRIMARY KEY REFERENCES exchange_agent_legs,
 actor uuid NOT NULL REFERENCES users,
 document_no bigint NOT NULL UNIQUE DEFAULT nextval('payout_instructions_document_no_seq'),
 attempted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 bank_reference text
);

ALTER FUNCTION npd_year_income(uuid,date) RENAME TO npd_income_before_agent_refunds;
CREATE FUNCTION npd_year_income(seller uuid,today date) RETURNS numeric LANGUAGE sql STABLE AS $$
 SELECT npd_income_before_agent_refunds(seller,today) - coalesce((
  SELECT sum(l.amount) FROM exchange_agent_legs l JOIN exchange_agent_debits x ON x.leg_id=l.id
  JOIN exchange_funding f ON f.deal_id=l.deal_id JOIN exchange_deals d ON d.id=l.deal_id
  WHERE l.kind='refund' AND d.executor_id=seller
  AND extract(year FROM f.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)
  AND NOT EXISTS(SELECT FROM exchange_agent_alerts a WHERE a.deal_id=d.id)),0)
$$;
