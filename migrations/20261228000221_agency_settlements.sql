-- New tasks may request cards before a principal has enrolled. Funding still requires
-- a registered mandate and a separately reviewed position for each transaction.
SET LOCAL lock_timeout='4s';
ALTER TABLE exchange_settings DROP CONSTRAINT exchange_settings_check,
 ADD CHECK ((card_agreement='' AND card_mandate='') OR
 (length(trim(card_agreement))>0 AND length(trim(card_mandate)) BETWEEN 3 AND 100)),
 ADD COLUMN npd_enabled boolean NOT NULL DEFAULT true;
ALTER TABLE mspos_control ADD COLUMN fee_return_sdk boolean NOT NULL DEFAULT false;

CREATE TABLE exchange_authorizations(
 seller uuid PRIMARY KEY REFERENCES users, agreement_id uuid NOT NULL REFERENCES seller_agreements,
 reference text NOT NULL, enabled boolean NOT NULL DEFAULT true,
 FOREIGN KEY(agreement_id,reference) REFERENCES exchange_mandates,
 reviewer uuid NOT NULL REFERENCES users, changed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE exchange_authorization_history (LIKE exchange_authorizations);
CREATE FUNCTION log_exchange_authorization() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN INSERT INTO exchange_authorization_history SELECT NEW.*; RETURN NEW; END $$;
CREATE TRIGGER log_authorization AFTER INSERT OR UPDATE ON exchange_authorizations FOR EACH ROW EXECUTE FUNCTION log_exchange_authorization();
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON exchange_authorization_history FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
INSERT INTO exchange_authorizations(seller,agreement_id,reference,reviewer)
 SELECT a.user_id,a.id,m.reference,m.reviewer FROM exchange_settings s JOIN seller_agreements a ON a.agreement_number=s.card_agreement
 JOIN exchange_mandates m ON m.agreement_id=a.id AND m.reference=s.card_mandate;

-- One immutable source per commission receipt or reversal.
CREATE TABLE agency_fee_events(
 id uuid PRIMARY KEY DEFAULT uuidv7(),deal_id uuid UNIQUE REFERENCES exchange_funding,
 original uuid REFERENCES mspos_jobs, reversal uuid REFERENCES mspos_jobs,
 agreement_id uuid NOT NULL REFERENCES seller_agreements, terminal text NOT NULL CHECK(terminal<>''),
 amount bigint NOT NULL CHECK(amount BETWEEN 1 AND 100000000),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 CHECK((deal_id IS NOT NULL AND original IS NULL AND reversal IS NULL) OR
       (deal_id IS NULL AND original IS NOT NULL AND reversal IS NOT NULL)), UNIQUE(original,reversal)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON agency_fee_events FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
ALTER TABLE mspos_jobs ADD COLUMN agency_event uuid UNIQUE REFERENCES agency_fee_events,
 DROP CONSTRAINT exactly_one_sale_source,
 ADD CONSTRAINT exactly_one_sale_source CHECK(num_nonnulls(order_id,subscription_job,fee_order,exchange_receipt,agency_event)=1);
CREATE FUNCTION protect_agency_job() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='DELETE' OR (NEW.id,NEW.agency_event,NEW.body,NEW.kind,NEW.amount,NEW.operation,NEW.created_at)
  IS DISTINCT FROM (OLD.id,OLD.agency_event,OLD.body,OLD.kind,OLD.amount,OLD.operation,OLD.created_at)
  OR (OLD.claimed_at IS NOT NULL AND (NEW.claimed_at,NEW.terminal) IS DISTINCT FROM (OLD.claimed_at,OLD.terminal))
  OR (OLD.proof IS NOT NULL AND NEW.proof IS DISTINCT FROM OLD.proof)
  OR (OLD.ofd_at IS NOT NULL AND NEW.ofd_at IS DISTINCT FROM OLD.ofd_at) THEN
  RAISE EXCEPTION 'immutable commission job';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER protect_agency BEFORE UPDATE OR DELETE ON mspos_jobs FOR EACH ROW WHEN(OLD.agency_event IS NOT NULL)
 EXECUTE FUNCTION protect_agency_job();

-- Only the accepted portion is offset. NPD entrepreneurs retain their IP exemption.
CREATE FUNCTION exchange_fee_offset() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v record; event_id uuid; k bigint:=NEW.platform_fee;
BEGIN
 IF k=0 THEN RETURN NEW; END IF;
 SELECT a.id,a.legal_type,a.user_id,u.email::text email,p.legal_name,coalesce(c.terminal,m.terminal) terminal
 INTO v FROM exchange_deals d LEFT JOIN exchange_card_orders c ON c.deal_id=d.id
 LEFT JOIN exchange_agent_invoices i ON i.deal_id=d.id
 JOIN seller_agreements a ON a.id=coalesce(c.agreement_id,i.agreement_id) AND a.user_id=d.executor_id
 JOIN seller_profiles p ON p.user_id=d.executor_id JOIN users u ON u.id=d.executor_id
 CROSS JOIN mspos_control m WHERE d.id=NEW.deal_id AND a.legal_type='self_employed_npd'
 AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized AND a.inn=p.inn
 AND p.legal_type=a.legal_type AND p.tax_regime='npd';
 IF NOT FOUND THEN
  IF EXISTS(SELECT FROM exchange_deals d JOIN seller_profiles p ON p.user_id=d.executor_id WHERE d.id=NEW.deal_id AND p.legal_type='self_employed_npd') THEN
   RAISE EXCEPTION 'invalid NPD commission basis' USING ERRCODE='23514';
  END IF;
  RETURN NEW;
 END IF;
 IF v.email IS NULL OR length(v.email)>64 OR v.email !~ '^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}$'
 OR nullif(trim(v.legal_name),'') IS NULL OR NOT EXISTS(SELECT FROM platform_fiscal_config WHERE kkt_taxation_system=1 AND direct_vat_code IS NULL)
 THEN RAISE EXCEPTION 'invalid commission details' USING ERRCODE='23514'; END IF;
 INSERT INTO agency_fee_events(deal_id,agreement_id,terminal,amount) VALUES(NEW.deal_id,v.id,v.terminal,k) RETURNING id INTO event_id;
 INSERT INTO mspos_jobs(agency_event,operation,kind,amount,body)
 VALUES(event_id,'sale','Income',k,jsonb_build_object('Items',jsonb_build_array(jsonb_build_object(
 'quantity',1,'unitCode',0,'object',11,'method',4,'vat',NULL,'label','Агентское вознаграждение по заказу '||NEW.deal_id,
 'price',k/100.0,'amount',k/100.0)),'amounts',jsonb_build_object('provision',k/100.0),
 'taxationSystem',1,'calculationPlace','miropencart.ru','russiaTimeZone',2,
 'isInternetPayment',true,'isBso',false,'customerInfo',v.legal_name,'email',v.email));
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_offset AFTER INSERT ON exchange_settlement_queue FOR EACH ROW EXECUTE FUNCTION exchange_fee_offset();
CREATE FUNCTION exchange_fee_gate() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM agency_fee_events e LEFT JOIN mspos_jobs j ON j.agency_event=e.id
 WHERE e.deal_id=NEW.deal_id AND (j.ofd_at IS NULL OR j.amount<>NEW.platform_fee)) THEN
 RAISE EXCEPTION 'commission awaits OFD' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_fee_gate BEFORE UPDATE OF state ON exchange_settlement_queue FOR EACH ROW EXECUTE FUNCTION exchange_fee_gate();

-- Reverse the exact ledger debit after buyer refund proof, even for a mixed cart.
CREATE FUNCTION reverse_module_commission() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE parent mspos_jobs; k bigint; ev uuid; r jsonb; tx text:=substr(NEW.operation,7);
BEGIN
 FOR parent IN SELECT * FROM mspos_jobs WHERE fee_order=NEW.order_id
   AND terminal=NEW.terminal AND proof IS NOT NULL ORDER BY id FOR UPDATE LOOP
  SELECT -sum(l.amount_kopecks) INTO k FROM ledger_entries l
  WHERE l.order_id=NEW.order_id AND l.user_id IS NULL AND l.entry_type='refund_debit' AND l.amount_kopecks<0
  AND EXISTS(SELECT FROM order_items i WHERE i.order_id=NEW.order_id AND i.seller_agreement_id=parent.fee_contract
   AND ((l.idempotency_key='cloud-refund:'||tx||':'||i.id||':platform' AND i.refunded_by=tx)
    OR (l.idempotency_key='cloud-refund:'||tx||':platform' AND NOT EXISTS(SELECT FROM order_items other WHERE other.order_id=i.order_id AND other.id<>i.id))));
  IF k IS NULL OR k<=0 THEN CONTINUE; END IF;
  IF k>NEW.amount OR k+coalesce((SELECT sum(amount) FROM agency_fee_events WHERE original=parent.id),0)>parent.amount THEN
    RAISE WARNING 'Commission refund needs reconciliation for job %',parent.id; CONTINUE;
  END IF;
  INSERT INTO agency_fee_events(original,reversal,agreement_id,terminal,amount)
  VALUES(parent.id,NEW.id,parent.fee_contract,parent.terminal,k) ON CONFLICT DO NOTHING RETURNING id INTO ev;
  IF NOT FOUND THEN CONTINUE; END IF;
  r:=jsonb_set(jsonb_set(jsonb_set(parent.body,'{amounts,provision}',to_jsonb(k/100.0)),
      '{Items,0,price}',to_jsonb(k/100.0)),'{Items,0,amount}',to_jsonb(k/100.0));
  INSERT INTO mspos_jobs(agency_event,operation,kind,amount,body) VALUES(ev,'commission:'||ev,'IncomeReturn',k,r);
 END LOOP;
 RETURN NEW;
END $$;
CREATE TRIGGER reverse_fee AFTER UPDATE OF ofd_at ON mspos_jobs FOR EACH ROW
 WHEN(OLD.ofd_at IS NULL AND NEW.ofd_at IS NOT NULL AND NEW.order_id IS NOT NULL AND NEW.kind='IncomeReturn' AND NEW.operation LIKE 'cloud:%')
 EXECUTE FUNCTION reverse_module_commission();

CREATE OR REPLACE FUNCTION settle_card(d uuid, actor uuid, report text, register_id text, provider text, digest text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE q exchange_settlement_queue; seller uuid; r payout_recipient_versions; supplier_inn text;
BEGIN
 SELECT * INTO q FROM exchange_settlement_queue WHERE deal_id=d AND state IN ('pending_review','submitted') FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT x.executor_id,c.receipt#>>'{Items,0,PurveyorData,Inn}' INTO seller,supplier_inn
 FROM exchange_deals x JOIN exchange_card_orders c ON c.deal_id=x.id
 WHERE x.id=d AND x.status='completed' AND actor NOT IN(x.executor_id,x.buyer_id)
 AND NOT EXISTS(SELECT FROM agency_fee_events e LEFT JOIN mspos_jobs j ON j.agency_event=e.id WHERE e.deal_id=d AND j.ofd_at IS NULL)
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
     AND inn=supplier_inn AND ((tax_regime='usn_no_vat' AND legal_type IN ('ip','ooo')) OR
      (tax_regime='npd' AND legal_type IN ('ip','self_employed_npd') AND npd_own_work_confirmed_at IS NOT NULL)) FOR UPDATE;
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

-- Count card income at collection. Keep only unfunded deals reserved.
CREATE OR REPLACE FUNCTION npd_income_before_agent_refunds(seller uuid,today date) RETURNS numeric LANGUAGE sql STABLE AS $$
 SELECT npd_store_income(seller,today)
 + coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
    WHERE s.seller_id=seller AND i.status='paid'
    AND extract(year FROM i.paid_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
 + coalesce((SELECT sum(q.executor_net+q.platform_fee) FROM exchange_settlement_queue q JOIN exchange_deals d ON d.id=q.deal_id
    WHERE d.executor_id=seller AND q.state='confirmed' AND d.settlement_channel NOT IN ('agent_transfer','b2c_cloudpayments_54fz')
    AND extract(year FROM q.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
 + coalesce((SELECT sum(f.amount_kopecks-CASE WHEN c.refunded_tx IS NULL THEN 0 ELSE q.buyer_refund END) FROM exchange_funding f JOIN exchange_deals d ON d.id=f.deal_id
    LEFT JOIN exchange_card_orders c ON c.deal_id=d.id LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
    WHERE d.executor_id=seller AND f.channel IN ('agent_transfer','b2c_cloudpayments_54fz')
    AND extract(year FROM f.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
$$;
CREATE OR REPLACE FUNCTION npd_capacity(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT additional>=0 AND npd_store_capacity(seller,additional+
   coalesce((SELECT sum(i.amount_kopecks)::bigint FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
     WHERE s.seller_id=seller AND i.status='pending' AND i.voided_at IS NULL),0)+
   coalesce((SELECT sum(coalesce(q.executor_net+q.platform_fee,d.gross_kopecks))::bigint
     FROM exchange_deals d LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
     WHERE d.executor_id=seller AND d.status IN ('awaiting_funding','in_progress','disputed','completed')
       AND (d.settlement_channel NOT IN ('agent_transfer','b2c_cloudpayments_54fz') OR d.status='awaiting_funding') AND q.state IS DISTINCT FROM 'confirmed'),0))
$$;
