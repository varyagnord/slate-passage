-- Only in a disposable migrated fixture. Shadow the source views with synthetic operations.
BEGIN;
CREATE TEMP TABLE npd_tax_positions AS SELECT * FROM public.npd_tax_positions WITH NO DATA;
CREATE TEMP TABLE orders AS SELECT * FROM public.orders WITH NO DATA;
CREATE TEMP TABLE order_items AS SELECT * FROM public.order_items WITH NO DATA;
CREATE TEMP TABLE seller_agreements AS SELECT * FROM public.seller_agreements WITH NO DATA;
CREATE TEMP TABLE ledger_entries AS SELECT * FROM public.ledger_entries WITH NO DATA;
CREATE TEMP TABLE payout_instructions AS SELECT * FROM public.payout_instructions WITH NO DATA;
CREATE TEMP TABLE payout_allocations AS SELECT * FROM public.payout_allocations WITH NO DATA;
CREATE TEMP TABLE payout_statement_matches AS SELECT * FROM public.payout_statement_matches WITH NO DATA;
CREATE TEMP TABLE payout_bank_postings AS SELECT * FROM public.payout_bank_postings WITH NO DATA;
CREATE TEMP TABLE payout_bank_statements AS SELECT * FROM public.payout_bank_statements WITH NO DATA;
-- Inject the exact migration views in the temporary schema using the test runner.
-- VIEWS
DO $test$
DECLARE
 seller uuid:=uuidv7(); contract uuid:=uuidv7(); purchase uuid:=uuidv7();
 item uuid; payout uuid:=uuidv7(); posting uuid:=uuidv7(); statement uuid:=uuidv7();
BEGIN
 INSERT INTO orders(id,status) VALUES(purchase,'paid');
 INSERT INTO seller_agreements(id,user_id,legal_type,doc_version,inn) VALUES(contract,seller,'self_employed_npd','2.3','000000000001');
 FOR k IN 1..2 LOOP
  item:=uuidv7();
  INSERT INTO order_items(id,order_id,seller_agreement_id,sale_legal_model,builtin_license,activation_mode)
   VALUES(item,purchase,contract,'agent',false,'immediate');
  INSERT INTO npd_tax_positions(order_id,item_id,seller_id,seller_inn,platform_fee_kopecks,line_total_kopecks,seller_net_kopecks,refunded)
   VALUES(purchase,item,seller,'000000000001',7500,50000,42500,0);
  INSERT INTO ledger_entries(order_id,entry_type,idempotency_key,amount_kopecks,created_at)
   VALUES(purchase,'platform_fee',item::text||':platform_fee',7500,now());
  INSERT INTO payout_allocations(instruction_id,item_id,amount) VALUES(payout,item,42500);
 END LOOP;
 ASSERT (SELECT status='missing_collection' FROM npd_settlement_events);
 UPDATE npd_tax_positions SET received_at=now();
 ASSERT (SELECT status='offset' AND amount=15000 FROM npd_settlement_events);
 UPDATE order_items SET activation_mode='deferred';
 ASSERT (SELECT status='access_review' FROM npd_settlement_events);
 UPDATE order_items SET activation_mode='immediate';
 UPDATE seller_agreements SET legal_type='ip';
 ASSERT NOT EXISTS(SELECT FROM npd_settlement_events);
 UPDATE seller_agreements SET legal_type='self_employed_npd',doc_version='2.2';
 ASSERT (SELECT status='contract_review' FROM npd_settlement_events);
 UPDATE orders SET fiscal_receipt_status='test';
 ASSERT NOT EXISTS(SELECT FROM npd_settlement_events);
 UPDATE orders SET fiscal_receipt_status='confirmed';
 UPDATE ledger_entries SET amount_kopecks=100;
 ASSERT (SELECT status='mismatch' FROM npd_settlement_events);
 UPDATE ledger_entries SET amount_kopecks=7500;
 UPDATE npd_tax_positions SET refunded=100 WHERE item_id=item;
 ASSERT (SELECT status='partial_review' AND amount IS NULL FROM npd_settlement_events WHERE event='refund');
 UPDATE npd_tax_positions SET refunded=50000 WHERE item_id=item;
 ASSERT (SELECT amount=7500 FROM npd_settlement_events WHERE event='refund');
 UPDATE npd_tax_positions SET refunded=0;
 INSERT INTO payout_instructions(id,seller_id,amount) VALUES(payout,seller,85000);
 ASSERT NOT EXISTS(SELECT FROM npd_settlement_events WHERE event='payout');
 INSERT INTO payout_statement_matches(instruction_id,posting_id,kind) VALUES(payout,posting,'executed');
 ASSERT (SELECT status='bank_review' FROM npd_settlement_events WHERE event='payout');
 INSERT INTO payout_bank_statements(id,bank_api) VALUES(statement,true);
 INSERT INTO payout_bank_postings(id,statement_id,booked_at,amount,currency,direction)
 VALUES(posting,statement,now(),85000,'RUB','debit');
 ASSERT (SELECT status='payment_review' AND amount=85000 FROM npd_settlement_events WHERE event='payout');
 ASSERT (SELECT count(*)=2 FROM npd_settlement_events);
 UPDATE order_items SET sale_legal_model='sublicense';
 ASSERT NOT EXISTS(SELECT FROM npd_settlement_events);
END $test$;
ROLLBACK;
