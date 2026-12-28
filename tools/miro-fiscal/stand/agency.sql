-- Isolated inputs. Use the production triggers and KKT constraints.
BEGIN;
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['seller_profiles','seller_agreements','users','exchange_deals','exchange_card_orders','exchange_agent_invoices','mspos_control','platform_fiscal_config','ledger_entries','order_items'] LOOP
  EXECUTE format('CREATE TEMP TABLE %I AS SELECT * FROM public.%I WITH NO DATA',t,t);
 END LOOP;
END $$;
CREATE TEMP TABLE mspos_jobs (LIKE public.mspos_jobs INCLUDING ALL);
CREATE TEMP TABLE agency_fee_events (LIKE public.agency_fee_events INCLUDING ALL);
CREATE TEMP TABLE exchange_settlement_queue (LIKE public.exchange_settlement_queue INCLUDING ALL);
CREATE TRIGGER exchange_offset AFTER INSERT ON exchange_settlement_queue FOR EACH ROW EXECUTE FUNCTION exchange_fee_offset();
CREATE TRIGGER exchange_fee_gate BEFORE UPDATE OF state ON exchange_settlement_queue FOR EACH ROW EXECUTE FUNCTION exchange_fee_gate();
CREATE TRIGGER reverse_fee AFTER UPDATE OF ofd_at ON mspos_jobs FOR EACH ROW
 WHEN(OLD.ofd_at IS NULL AND NEW.ofd_at IS NOT NULL AND NEW.order_id IS NOT NULL AND NEW.kind='IncomeReturn' AND NEW.operation LIKE 'cloud:%')
 EXECUTE FUNCTION reverse_module_commission();
DO $$
DECLARE s uuid:=uuidv7(); a uuid:=uuidv7(); d uuid:=uuidv7(); o uuid:=uuidv7(); parent uuid; item uuid:=uuidv7(); ref text; part bigint;
BEGIN
 INSERT INTO mspos_control(terminal,sale_fee_sdk) VALUES('test',true);
 INSERT INTO platform_fiscal_config(kkt_taxation_system) VALUES(1);
 INSERT INTO users(id,email,email_verified_at,is_anonymized) VALUES(s,'agent@example.org',now(),false);
 INSERT INTO seller_profiles(user_id,inn,legal_type,tax_regime,legal_name) VALUES(s,'000000000001','self_employed_npd','npd','Тест');
 INSERT INTO seller_agreements(id,user_id,legal_type,inn) VALUES(a,s,'self_employed_npd','000000000001');
 INSERT INTO exchange_deals(id,executor_id) VALUES(d,s);
 INSERT INTO exchange_card_orders(deal_id,agreement_id,terminal) VALUES(d,a,'test');
 INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,30001,63002,7000);
 ASSERT (SELECT count(*)=1 FROM agency_fee_events WHERE deal_id=d AND amount=7000);
 ASSERT (SELECT body#>>'{Items,0,object}'='11' AND body#>>'{Items,0,AgentSign}' IS NULL AND body->>'email'='agent@example.org'
   AND (body#>>'{amounts,provision}')::numeric=70 AND kind='Income' FROM mspos_jobs);
 BEGIN
  UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=d;
  RAISE EXCEPTION 'payout allowed before fee confirmation';
 EXCEPTION WHEN check_violation THEN NULL; END;
 UPDATE mspos_jobs SET proof='{"fd":1}',claimed_at=now(),ofd_at=now();
 UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=d;
 UPDATE seller_profiles SET legal_type='ip';
 UPDATE seller_agreements SET legal_type='ip';
 d:=uuidv7();
 INSERT INTO exchange_deals(id,executor_id) VALUES(d,s);
 INSERT INTO exchange_agent_invoices(deal_id,agreement_id) VALUES(d,a);
 INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,0,90000,10000);
 ASSERT NOT EXISTS(SELECT FROM agency_fee_events WHERE deal_id=d);
 INSERT INTO order_items(id,order_id,seller_agreement_id) VALUES(item,o,a);
 INSERT INTO mspos_jobs(fee_order,fee_contract,operation,kind,amount,body,claimed_at,terminal,proof,ofd_at)
 SELECT o,a,'sale_fee','Income',7000,body,now(),'test','{"fd":2}',now() FROM mspos_jobs RETURNING id INTO parent;
 FOREACH part IN ARRAY ARRAY[2123,4877] LOOP
  ref:=part::text;
  INSERT INTO ledger_entries(order_id,entry_type,amount_kopecks,idempotency_key) VALUES(o,'refund_debit',-part,'cloud-refund:'||ref||':platform');
  INSERT INTO mspos_jobs(order_id,operation,kind,amount,body,claimed_at,terminal,proof)
  VALUES(o,'cloud:'||ref,'IncomeReturn',part*10,'{}',now(),'test',jsonb_build_object('fd',ref));
  UPDATE mspos_jobs SET ofd_at=now() WHERE operation='cloud:'||ref;
  UPDATE mspos_jobs SET ofd_at=ofd_at WHERE operation='cloud:'||ref;
  ASSERT EXISTS(SELECT FROM mspos_jobs WHERE kind='IncomeReturn' AND amount=part AND (body#>>'{amounts,provision}')::numeric*100=part);
 END LOOP;
 ASSERT (SELECT count(*)=2 AND sum(amount)=7000 FROM agency_fee_events WHERE original=parent);
END $$;
-- PULL_QUERY
EXECUTE agency_pull('test',true,true,false);
EXECUTE agency_pull('other',true,true,true);
DO $$ BEGIN ASSERT NOT EXISTS(SELECT FROM mspos_jobs WHERE agency_event IS NOT NULL AND kind='IncomeReturn' AND claimed_at IS NOT NULL); END $$;
EXECUTE agency_pull('test',true,true,true);
EXECUTE agency_pull('test',true,true,true);
DO $$ BEGIN ASSERT (SELECT count(*)=1 FROM mspos_jobs WHERE claimed_at IS NOT NULL AND proof IS NULL); END $$;
UPDATE mspos_jobs SET proof='{"fd":6}',ofd_at=now() WHERE claimed_at IS NOT NULL AND proof IS NULL;
EXECUTE agency_pull('test',true,true,true);
DO $$ BEGIN ASSERT (SELECT count(*)=2 FROM mspos_jobs WHERE agency_event IS NOT NULL AND kind='IncomeReturn' AND claimed_at IS NOT NULL AND terminal='test'); END $$;
ROLLBACK;
