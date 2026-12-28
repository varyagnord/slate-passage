-- Run only against the migrated disposable demo database.
BEGIN;
DO $$
DECLARE
 b uuid; e uuid; d uuid; c text;
BEGIN
 SELECT id INTO b FROM users LIMIT 1;
 SELECT id INTO e FROM users WHERE id<>b LIMIT 1;
 FOREACH c IN ARRAY ARRAY['b2b_elba_nominal_edo','b2c_cloudpayments_54fz'] LOOP
 INSERT INTO exchange_deals(deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
 VALUES(uuidv7()::text,b,e,'Fixture',c,'standard',10000,1000,1000,9000,'awaiting_funding') RETURNING id INTO d;
 BEGIN
   INSERT INTO exchange_funding VALUES(d,c,'test',9999,'RUB',now());
   RAISE EXCEPTION 'Wrong amount accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 IF c='b2c_cloudpayments_54fz' THEN
  BEGIN
   INSERT INTO exchange_funding VALUES(d,c,'test',10000,'RUB',now());
   RAISE EXCEPTION 'Missing proof accepted';
  EXCEPTION WHEN check_violation THEN NULL; END;
  ASSERT EXISTS(SELECT FROM exchange_deals WHERE id=d AND status='awaiting_funding');
  CONTINUE;
 END IF;
 INSERT INTO exchange_funding VALUES(d,c,'test',10000,'RUB',now());
 IF NOT EXISTS(SELECT FROM exchange_deals WHERE id=d AND status='in_progress' AND payment_hold_status='b2b_funded_nominal')
 THEN RAISE EXCEPTION 'Missing hold'; END IF;
 BEGIN
   INSERT INTO exchange_funding VALUES(d,c,'test2',10000,'RUB',now());
   RAISE EXCEPTION 'Second hold accepted';
 EXCEPTION WHEN unique_violation THEN NULL; END;
 BEGIN
   INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,5000,4501,500);
   RAISE EXCEPTION 'Over-allocation allowed';
 EXCEPTION WHEN check_violation THEN NULL; END;
 INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,5000,4500,500);
 END LOOP;
END $$;
ROLLBACK;
