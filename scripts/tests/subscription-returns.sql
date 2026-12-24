-- Run via psql in a disposable, migrated PostgreSQL fixture without workers.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE inv uuid=uuidv7(); sub uuid; m uuid; seller uuid; buyer uuid; plan uuid; request uuid;
BEGIN
 SELECT id,seller_id INTO STRICT m,seller FROM modules WHERE seller_id IS NOT NULL LIMIT 1;
 SELECT id INTO STRICT buyer FROM users WHERE id<>seller AND role_code='buyer' LIMIT 1;
 INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
 VALUES(m,seller,uuidv7()::text,'fixture','updates_support','monthly',10001,2000,'period') RETURNING id INTO plan;
 INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,status,auto_renew,current_period_start,current_period_end)
 VALUES(plan,m,seller,buyer,'cloudpayments',10001,'active',false,now(),now()+interval '1 month') RETURNING id INTO sub;
 INSERT INTO subscription_invoices(id,subscription_id,cycle_number,amount_kopecks,period_start,period_end,provider,status,fiscal_source,receipt_lines,receipt_payload)
 VALUES(inv,sub,1,10001,now(),now()+interval '1 month','cloudpayments','paid','mspos',
 subscription_lines('Fixture','updates_support',10001,2000,now(),now()+interval '1 month'),
 '{"cloudpayments":{"customerReceipt":{"Items":[{"object":9,"amount":80.01,"AgentSign":64},{"object":4,"amount":20,"AgentSign":64}]}}}');
 UPDATE subscription_invoices SET platform_fee_kopecks=1500,seller_net_kopecks=8501 WHERE id=inv;
 INSERT INTO subscription_receipt_jobs(invoice_id,kind,lines,electronic_kopecks,offset_kopecks,state,installment,due_at)
 SELECT id,'support_offset',jsonb_build_array(receipt_lines->1||'{"method":4}'::jsonb),0,2000,'awaiting_service',1,now() FROM subscription_invoices WHERE id=inv;
 IF subscription_return(inv,inv||'-1',1234)<>'partial' THEN RAISE EXCEPTION 'partial'; END IF;
 IF subscription_return(inv,inv||'-1',1234)<>'duplicate' THEN RAISE EXCEPTION 'duplicate'; END IF;
 IF subscription_return(inv,inv||'-2',10000)<>'invalid' THEN RAISE EXCEPTION 'overpayment'; END IF;
 IF subscription_return(inv,inv||'-2',8767)<>'full' THEN RAISE EXCEPTION 'final'; END IF;
 IF NOT (SELECT count(*)=2 AND sum(amount)=10001 AND sum(fee_return)=1500 FROM subscription_refunds WHERE invoice_id=inv)
 OR NOT (SELECT count(*)=2 AND sum(amount)=10001 AND bool_and(body#>>'{Items,0,AgentSign}'='64')
   FROM mspos_jobs j JOIN subscription_receipt_jobs r ON r.request_id=j.subscription_job WHERE r.invoice_id=inv)
 OR EXISTS(SELECT FROM subscription_receipt_jobs WHERE invoice_id=inv AND kind='support_offset' AND state<>'voided')
 THEN RAISE EXCEPTION 'Invalid accounting'; END IF;
END $$;
ROLLBACK;
