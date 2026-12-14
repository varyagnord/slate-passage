-- Only reconciled bank evidence belongs here. Neither a submitted bid nor a
-- browser redirect is sufficient. No write handler is exposed to the browser.
CREATE TABLE exchange_funding (
 deal_id uuid PRIMARY KEY REFERENCES exchange_deals(id) ON DELETE RESTRICT,
 channel text NOT NULL CHECK(channel IN ('b2c_cloudpayments_54fz','b2b_elba_nominal_edo')),
 reference text NOT NULL CHECK(length(btrim(reference))>0 AND reference=btrim(reference)),
 amount_kopecks bigint NOT NULL CHECK(amount_kopecks>0),
 currency text NOT NULL CHECK(currency='RUB'),
 confirmed_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(channel,reference)
);
CREATE FUNCTION apply_exchange_funding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE exchange_deals SET status='in_progress', updated_at=now(),
    payment_hold_status=CASE NEW.channel WHEN 'b2c_cloudpayments_54fz' THEN 'held_in_escrow' ELSE 'b2b_funded_nominal' END
 WHERE id=NEW.deal_id AND status='awaiting_funding' AND settlement_channel=NEW.channel
   AND gross_kopecks=NEW.amount_kopecks AND payment_hold_status IN ('pending_hold','b2b_invoice_issued');
 IF NOT FOUND THEN RAISE EXCEPTION 'funding reconciliation mismatch' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_funding_confirmed AFTER INSERT ON exchange_funding
 FOR EACH ROW EXECUTE FUNCTION apply_exchange_funding();

CREATE TABLE exchange_settlement_queue (
 deal_id uuid PRIMARY KEY REFERENCES exchange_funding(deal_id),
 buyer_refund bigint NOT NULL CHECK(buyer_refund>=0),
 executor_net bigint NOT NULL CHECK(executor_net>=0),
 platform_fee bigint NOT NULL CHECK(platform_fee>=0),
 state text NOT NULL DEFAULT 'pending_review' CHECK(state IN ('pending_review','submitted','reconcile','confirmed')),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX exchange_unsettled ON exchange_settlement_queue(created_at) WHERE state<>'confirmed';
CREATE FUNCTION check_exchange_allocation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT FROM exchange_funding WHERE deal_id=NEW.deal_id
    AND amount_kopecks=NEW.buyer_refund+NEW.executor_net+NEW.platform_fee)
 THEN RAISE EXCEPTION 'settlement allocation mismatch' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_allocation BEFORE INSERT OR UPDATE ON exchange_settlement_queue
 FOR EACH ROW EXECUTE FUNCTION check_exchange_allocation();
