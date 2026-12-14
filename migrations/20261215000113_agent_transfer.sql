-- An ordinary transfer does not constitute a hold. Existing rails retain their own states.
ALTER TABLE exchange_tasks DROP CONSTRAINT exchange_tasks_settlement_mode_check,
 ADD CHECK(settlement_mode IN ('b2c_cloudpayments','b2b_elba_nominal','agent_transfer'));
ALTER TABLE exchange_deals DROP CONSTRAINT exchange_deals_settlement_channel_check,
 DROP CONSTRAINT exchange_deals_payment_hold_status_check,
 ADD CHECK(settlement_channel IN ('b2c_cloudpayments_54fz','b2b_elba_nominal_edo','agent_transfer')),
 ADD CHECK(payment_hold_status IN ('pending_hold','held_in_escrow','b2b_invoice_issued','b2b_funded_nominal','released','split_dispute','refunded','agent_received')),
 ADD CHECK(payment_hold_status<>'agent_received' OR settlement_channel='agent_transfer');
ALTER TABLE exchange_funding DROP CONSTRAINT exchange_funding_channel_check,
 ADD CHECK(channel IN ('b2c_cloudpayments_54fz','b2b_elba_nominal_edo','agent_transfer'));

CREATE TABLE exchange_agent_invoices(
 deal_id uuid PRIMARY KEY REFERENCES exchange_deals,
 agreement_id uuid NOT NULL REFERENCES seller_agreements,
 actor uuid NOT NULL REFERENCES users,
 buyer_inn text NOT NULL CHECK(buyer_inn ~ '^([0-9]{10}|[0-9]{12})$'),
 bank text NOT NULL CHECK(bank IN ('tochka','tbank')),
 bik text NOT NULL CHECK(bik ~ '^[0-9]{9}$'),
 account text NOT NULL CHECK(account ~ '^40702[0-9]{15}$'),
 account_digest text NOT NULL,
 amount bigint NOT NULL CHECK(amount>0),
 issued_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE exchange_agent_matches(
 deal_id uuid PRIMARY KEY REFERENCES exchange_agent_invoices,
 posting_id uuid NOT NULL UNIQUE REFERENCES payout_bank_postings,
 actor uuid NOT NULL REFERENCES users,
 checked_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE FUNCTION match_agent_transfer() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE amt bigint; at_bank timestamptz;
BEGIN
 SELECT m.amount,m.booked_at INTO amt,at_bank
 FROM exchange_agent_invoices i JOIN exchange_deals d ON d.id=i.deal_id
 JOIN payout_bank_postings m ON m.id=NEW.posting_id
 JOIN payout_bank_statements b ON b.id=m.statement_id
 WHERE i.deal_id=NEW.deal_id AND d.settlement_channel='agent_transfer' AND d.status='awaiting_funding'
 AND d.payment_hold_status='b2b_invoice_issued' AND m.document=i.deal_id
 AND m.bank=i.bank AND m.source_digest=i.account_digest AND m.beneficiary='' AND b.beneficiary=''
 AND m.counterparty_inn=i.buyer_inn AND m.counterparty_digest IS NOT NULL AND m.currency='RUB'
 AND m.amount=i.amount AND m.amount=d.gross_kopecks AND m.direction='credit' AND m.reverses IS NULL
 AND m.booked_at BETWEEN i.issued_at AND now()
 AND NOT EXISTS(SELECT FROM payout_bank_postings p WHERE p.bank=m.bank AND p.source_digest=m.source_digest AND p.reverses=m.operation)
 AND NOT EXISTS(SELECT FROM payout_statement_matches WHERE posting_id=m.id)
 FOR UPDATE OF d,m;
 IF NOT FOUND THEN RAISE EXCEPTION 'agent transfer mismatch' USING ERRCODE='23514'; END IF;
 INSERT INTO exchange_funding(deal_id,channel,reference,amount_kopecks,currency,confirmed_at)
 VALUES(NEW.deal_id,'agent_transfer',NEW.posting_id::text,amt,'RUB',at_bank);
 RETURN NEW;
END $$;
CREATE TRIGGER agent_match AFTER INSERT ON exchange_agent_matches FOR EACH ROW EXECUTE FUNCTION match_agent_transfer();

CREATE OR REPLACE FUNCTION apply_exchange_funding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.channel='agent_transfer' AND NOT EXISTS(SELECT FROM exchange_agent_matches WHERE deal_id=NEW.deal_id AND posting_id::text=NEW.reference)
 THEN RAISE EXCEPTION 'missing statement' USING ERRCODE='23514'; END IF;
 UPDATE exchange_deals SET status='in_progress', updated_at=now(),
    payment_hold_status=CASE NEW.channel WHEN 'b2c_cloudpayments_54fz' THEN 'held_in_escrow'
     WHEN 'agent_transfer' THEN 'agent_received' ELSE 'b2b_funded_nominal' END
 WHERE id=NEW.deal_id AND status='awaiting_funding' AND settlement_channel=NEW.channel
   AND gross_kopecks=NEW.amount_kopecks AND payment_hold_status IN ('pending_hold','b2b_invoice_issued');
 IF NOT FOUND THEN RAISE EXCEPTION 'funding reconciliation mismatch' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE OR REPLACE FUNCTION npd_year_income(seller uuid,today date) RETURNS numeric LANGUAGE sql STABLE AS $$
 SELECT npd_store_income(seller,today)
 + coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
    WHERE s.seller_id=seller AND i.status='paid'
    AND extract(year FROM i.paid_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
 + coalesce((SELECT sum(q.executor_net+q.platform_fee) FROM exchange_settlement_queue q JOIN exchange_deals d ON d.id=q.deal_id
    WHERE d.executor_id=seller AND q.state='confirmed' AND d.settlement_channel<>'agent_transfer'
    AND extract(year FROM q.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
 + coalesce((SELECT sum(f.amount_kopecks) FROM exchange_funding f JOIN exchange_deals d ON d.id=f.deal_id
    WHERE d.executor_id=seller AND f.channel='agent_transfer'
    AND extract(year FROM f.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
$$;
CREATE OR REPLACE FUNCTION npd_capacity(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT additional>=0 AND npd_store_capacity(seller,additional+
   coalesce((SELECT sum(i.amount_kopecks)::bigint FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
     WHERE s.seller_id=seller AND i.status='pending' AND i.voided_at IS NULL),0)+
   coalesce((SELECT sum(coalesce(q.executor_net+q.platform_fee,d.gross_kopecks))::bigint
     FROM exchange_deals d LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
     WHERE d.executor_id=seller AND d.status IN ('awaiting_funding','in_progress','disputed','completed')
       AND (d.settlement_channel<>'agent_transfer' OR d.status='awaiting_funding') AND q.state IS DISTINCT FROM 'confirmed'),0))
$$;
