BEGIN;
CREATE TEMP TABLE mspos_jobs (LIKE public.mspos_jobs INCLUDING ALL);
CREATE TRIGGER preserve_sale_fee BEFORE UPDATE OR DELETE ON mspos_jobs FOR EACH ROW EXECUTE FUNCTION protect_sale_fee();
CREATE TEMP TABLE mspos_control AS SELECT false sale_fee_sdk,false subscription_sdk,false exchange_sdk,false agent_sdk;
DO $$ DECLARE t text;
BEGIN
 FOREACH t IN ARRAY ARRAY['orders','npd_orders','npd_collections','npd_tax_positions','order_items','ledger_entries','users','seller_agreements','seller_profiles','cloudpayments_orders','platform_fiscal_config']
 LOOP EXECUTE format('CREATE TEMP TABLE %I AS SELECT * FROM public.%I WITH NO DATA',t,t); END LOOP;
END $$;
-- VIEWS
DO $$
DECLARE
 seller uuid:=uuidv7(); contract uuid:=uuidv7(); purchase uuid:=uuidv7(); item uuid:=uuidv7();
BEGIN
 INSERT INTO users(id,email,email_verified_at,is_anonymized) VALUES(seller,'author@example.org',now(),false);
 INSERT INTO platform_fiscal_config(kkt_taxation_system) VALUES(1);
 INSERT INTO orders(id,status,total_kopecks,paid_at,created_at,external_payment_id) VALUES(purchase,'paid',100000,now(),now(),'test');
 INSERT INTO seller_agreements(id,user_id,legal_type,doc_version,inn,kind,signed_at) VALUES(contract,seller,'self_employed_npd','2.3','000000000001','joining_statement',now());
 INSERT INTO seller_profiles(user_id,legal_type,inn,legal_name,tax_regime) VALUES(seller,'self_employed_npd','000000000001','Тест','npd');
 INSERT INTO npd_orders(order_id,kind,seller_inn,seller_agreement) VALUES(purchase,'b2c_individual','000000000001',contract);
 INSERT INTO npd_collections(order_id,received_at,source,reference) VALUES(purchase,now(),'cloud_webhook','test');
 INSERT INTO cloudpayments_orders(order_id,is_test,smoke,refunded_kopecks,fiscal_source,terminal_public_id)
 VALUES(purchase,false,false,0,'mspos','test');
 INSERT INTO order_items(id,order_id,seller_agreement_id,sale_legal_model,builtin_license,activation_mode,seller_id,line_total_kopecks,pending_slots,platform_fee_kopecks)
 VALUES(item,purchase,contract,'agent',false,'immediate',seller,100000,0,15007);
 INSERT INTO npd_tax_positions(order_id,item_id,seller_id,seller_inn,platform_fee_kopecks,line_total_kopecks,seller_net_kopecks,refunded,received_at)
 VALUES(purchase,item,seller,'000000000001',15007,100000,84993,0,now());
 INSERT INTO ledger_entries(order_id,entry_type,idempotency_key,amount_kopecks,created_at)
 VALUES(purchase,'platform_fee',item::text||':platform_fee',15007,now());
 PERFORM pg_temp.queue_sale_fee(purchase);
 ASSERT NOT EXISTS(SELECT FROM mspos_jobs);
 INSERT INTO mspos_jobs(order_id,operation,kind,amount,body,claimed_at,terminal)
 VALUES(purchase,'sale','Income',100000,'{}',now(),'test');
 UPDATE cloudpayments_orders SET is_test=true;
 PERFORM pg_temp.queue_sale_fee(purchase);
 UPDATE cloudpayments_orders SET is_test=false;
 UPDATE seller_agreements SET doc_version='2.2';
 PERFORM pg_temp.queue_sale_fee(purchase);
 UPDATE seller_agreements SET doc_version='2.3';
 UPDATE users SET email_verified_at=NULL;
 PERFORM pg_temp.queue_sale_fee(purchase);
 UPDATE users SET email_verified_at=now();
 UPDATE order_items SET activation_mode='deferred';
 PERFORM pg_temp.queue_sale_fee(purchase);
 UPDATE order_items SET activation_mode='immediate';
 ASSERT NOT EXISTS(SELECT FROM mspos_jobs WHERE fee_order IS NOT NULL);
 PERFORM pg_temp.queue_sale_fee(purchase);
 PERFORM pg_temp.queue_sale_fee(purchase);
 ASSERT (SELECT count(*)=2 FROM mspos_jobs);
END $$;
-- PULL_QUERY
EXECUTE pull('test',true,false,false);
UPDATE mspos_jobs SET proof='{"fd":117,"fn":"0000000000000001"}' WHERE operation='sale';
EXECUTE pull('test',true,false,false);
UPDATE mspos_control SET sale_fee_sdk=true;
EXECUTE pull('test',false,false,false);
EXECUTE pull('wrong',true,false,false);
DO $$ BEGIN ASSERT (SELECT claimed_at IS NULL FROM mspos_jobs WHERE fee_order IS NOT NULL); END $$;
EXECUTE pull('test',true,false,false);
EXECUTE pull('test',true,false,false);
UPDATE mspos_jobs SET proof='{"fd":118,"fp":1234,"fn":"0000000000000001"}',ofd_at=now() WHERE fee_order IS NOT NULL;
DO $$ BEGIN
 BEGIN
   UPDATE mspos_jobs SET amount=1 WHERE fee_order IS NOT NULL;
   RAISE EXCEPTION 'mutation allowed';
 EXCEPTION WHEN raise_exception THEN ASSERT SQLERRM='immutable sale offset'; END;
 ASSERT (SELECT count(*)=2 FROM mspos_jobs WHERE proof IS NOT NULL);
END $$;
EXECUTE pull('test',true,false,false);
ROLLBACK;
