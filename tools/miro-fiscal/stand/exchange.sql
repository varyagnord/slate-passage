-- Only in the isolated test-offset database. Seed unrelated identities without real accounts.
BEGIN;
ALTER TABLE exchange_card_orders DROP CONSTRAINT exchange_card_orders_agreement_id_mandate_fkey, DROP CONSTRAINT exchange_card_orders_agreement_id_fkey;
ALTER TABLE exchange_deals DROP CONSTRAINT exchange_deals_buyer_id_fkey, DROP CONSTRAINT exchange_deals_executor_id_fkey;
DO $$
DECLARE d uuid; buyer uuid:=uuidv7(); seller uuid:=uuidv7(); k bigint:=100003; back bigint; subject int; ref text;
BEGIN
 FOREACH back IN ARRAY ARRAY[0,30001,100003] LOOP
  d:=uuidv7(); subject:=CASE WHEN back=0 THEN 3 ELSE 4 END; ref:=back::text||'1';
  SET LOCAL session_replication_role=replica;
  INSERT INTO exchange_deals(id,deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
   VALUES(d,d::text,buyer,seller,'Test','b2c_cloudpayments_54fz','standard',k,1000,10000,k-10000,'awaiting_funding');
  INSERT INTO exchange_milestones(deal_id,position,title,amount_kopecks) VALUES(d,1,'Test',k);
  INSERT INTO exchange_card_orders(deal_id,agreement_id,mandate,terminal,amount,receipt)
  VALUES(d,uuidv7(),'doc','test',k,jsonb_build_object('email','test@example.org','Items',jsonb_build_array(jsonb_build_object(
   'AgentSign',64,'PurveyorData',jsonb_build_object('Inn','1234567890'),'method',1,'object',subject))));
  SET LOCAL session_replication_role=origin;
  BEGIN
   INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency) VALUES(d,'b2c_cloudpayments_54fz',ref,k,'RUB');
   RAISE EXCEPTION 'missing proof accepted';
  EXCEPTION WHEN check_violation THEN NULL; END;
  UPDATE exchange_card_orders SET checked_tx=ref,paid_tx=ref,paid_at=now() WHERE deal_id=d;
  INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency) VALUES(d,'b2c_cloudpayments_54fz',ref,k,'RUB');
  ASSERT EXISTS(SELECT FROM exchange_milestones WHERE deal_id=d AND status='in_progress');
  BEGIN
   INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency) VALUES(d,'b2c_cloudpayments_54fz',ref,k,'RUB');
   RAISE EXCEPTION 'duplicate accepted';
  EXCEPTION WHEN unique_violation THEN NULL; END;
  BEGIN
   INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,back,k-back,1);
   RAISE EXCEPTION 'over-allocation accepted';
  EXCEPTION WHEN check_violation THEN NULL; END;
  INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES(d,back,k-back-(k-back)/10,(k-back)/10);
  UPDATE exchange_deals SET status='completed' WHERE id=d;
  ASSERT NOT settle_card(d,uuidv7(),'report','register','test','test');
  IF back>0 THEN
   UPDATE exchange_card_orders SET refunded_tx='r'||ref,refunded_at=now() WHERE deal_id=d;
   PERFORM exchange_card_receipt(d,'refund',back);
  END IF;
  ASSERT (SELECT count(*)=1+(back>0)::int+(back<k)::int AND
   sum((body#>>'{amounts,advancePayment}')::numeric*100)=k-back AND
   sum((body#>>'{amounts,electronic}')::numeric*100*CASE WHEN kind='Income' THEN 1 ELSE -1 END)=k-back AND
   bool_and((body#>>'{Items,0,object}')::int=subject AND (body#>>'{Items,0,method}')::int=CASE WHEN phase='offset' THEN 4 ELSE 1 END)
   FROM exchange_card_receipts r JOIN mspos_jobs j ON j.exchange_receipt=r.id WHERE r.deal_id=d);
 END LOOP;
END $$;
ROLLBACK;
