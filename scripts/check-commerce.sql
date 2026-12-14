-- Only for disposable demo data. No network effects or persistent changes.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
 seller uuid; buyer uuid; product uuid; plan uuid; sub uuid; i uuid; item uuid; deal uuid;
 token uuid; own text:='500100732259'; today date:=(now() AT TIME ZONE 'Europe/Moscow')::date;
 rail text; n int; total bigint; last_due timestamptz;
BEGIN
 SELECT id,seller_id INTO STRICT product,seller FROM modules LIMIT 1;
 SELECT id INTO STRICT buyer FROM users WHERE id<>seller LIMIT 1;
 INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at,selling_state,npd_own_work_confirmed_at)
 VALUES(seller,'Тест','npd','ip','Автор',own,now(),'active',now())
 ON CONFLICT(user_id) DO UPDATE SET inn=own,tax_regime='npd',legal_type='ip',verified_at=now(),selling_state='active',npd_own_work_confirmed_at=now();
 IF NOT EXISTS(SELECT FROM payout_npd_requests WHERE seller_id=seller AND check_date=today AND state='queued') THEN
 RAISE EXCEPTION 'profile did not queue'; END IF;
 INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload) VALUES(own,'fns_npd',today,'npd_active','{}');
 INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
 VALUES(seller,own,today,npd_tax_limit()-50000,'stage','019af100-0000-7000-8000-000000000001');
 IF commerce_allowed(seller,1) THEN RAISE EXCEPTION 'pending check allowed'; END IF;
 UPDATE payout_npd_requests SET state='active' WHERE seller_id=seller;
 IF NOT commerce_allowed(seller,50000) THEN RAISE EXCEPTION 'limit rejected'; END IF;

 INSERT INTO exchange_deals(deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status,npd_check_status)
 VALUES(uuidv7()::text,buyer,seller,'Fixture','b2c_cloudpayments_54fz','standard',10000,1000,1000,9000,'awaiting_funding','npd_active') RETURNING id INTO deal;
 IF commerce_allowed(seller,40001) THEN RAISE EXCEPTION 'exchange reserve ignored'; END IF;
 INSERT INTO exchange_funding VALUES(deal,'b2c_cloudpayments_54fz','fake-bank-hold',10000,'RUB',now());
 UPDATE exchange_deals SET status='completed' WHERE id=deal;
 INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(deal,0,9000,1000);
 UPDATE taxpayer_checks SET status='npd_inactive' WHERE inn=own;
 BEGIN
 UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=deal;
 RAISE EXCEPTION 'stale flag allowed transfer';
 EXCEPTION WHEN check_violation THEN NULL; END;
 UPDATE taxpayer_checks SET status='npd_active' WHERE inn=own;
 UPDATE exchange_settlement_queue SET state='submitted' WHERE deal_id=deal;
 UPDATE exchange_settlement_queue SET state='confirmed',confirmed_at=now(),transfer_reference='bank-transfer-test' WHERE deal_id=deal;
 IF NOT commerce_allowed(seller,40000) OR commerce_allowed(seller,40001) THEN RAISE EXCEPTION 'wrong settled exposure'; END IF;

 SELECT count(*),sum(amount),max(due) INTO n,total,last_due FROM support_installments(100001,'2024-01-31 00:00+03','2025-01-31 00:00+03',12);
 IF (n,total,last_due) IS DISTINCT FROM (12,100001::bigint,'2025-01-31 00:00+03'::timestamptz) THEN RAISE EXCEPTION 'schedule'; END IF;
 IF (SELECT count(*) FROM support_installments(100001,now(),now()+interval '1 year',1))<>1 THEN RAISE EXCEPTION 'single service'; END IF;
 INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
 VALUES(product,seller,uuidv7()::text,'Fixture','updates_support','yearly',10000,3000,'monthly') RETURNING id INTO plan;
 FOREACH rail IN ARRAY ARRAY['cloudpayments','tbank','tochka','yookassa'] LOOP
 INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,current_period_start,current_period_end,next_charge_at,auto_renew,mandate_at,mandate_amount,mandate_interval,payment_token_cipher)
 VALUES(plan,product,seller,buyer,rail,10000,now()-interval '1 year',now(),now(),true,now(),10000,'yearly','fixture') RETURNING id INTO sub;
 INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,provider,period_start,period_end,receipt_lines)
 VALUES(sub,1,10000,rail,now(),now()+interval '1 year',subscription_lines('Тест','updates_support',10000,3000,now(),now()+interval '1 year')) RETURNING id INTO STRICT i;
 UPDATE taxpayer_checks SET status='error' WHERE inn=own;
 IF claim_renewal(i) IS NOT NULL THEN RAISE EXCEPTION 'charged without approval'; END IF;
 UPDATE taxpayer_checks SET status='npd_active' WHERE inn=own;
 token:=claim_renewal(i);
 IF token IS NULL OR claim_renewal(i) IS NOT NULL THEN RAISE EXCEPTION 'wrong claim count'; END IF;
 UPDATE module_subscriptions SET auto_renew=false WHERE id=sub;
 IF NOT EXISTS(SELECT FROM renewal_dispatch WHERE invoice_id=i AND state='reconcile') THEN RAISE EXCEPTION 'lost ambiguous charge'; END IF;
 END LOOP;
 IF commerce_allowed(seller,1) OR NOT commerce_allowed(seller,0) THEN RAISE EXCEPTION 'pending capacity mismatch'; END IF;
END $$;
ROLLBACK;
