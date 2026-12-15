ALTER TABLE payout_policy DROP CONSTRAINT payout_policy_preferred_bank_check, ADD CHECK(preferred_bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE payout_order_routes DROP CONSTRAINT payout_order_routes_preferred_bank_check, ADD CHECK(preferred_bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE payout_instructions DROP CONSTRAINT payout_instructions_bank_check, ADD CHECK(bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE payout_fund_checks DROP CONSTRAINT payout_fund_checks_bank_check, ADD CHECK(bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE payout_bank_statements DROP CONSTRAINT payout_bank_statements_bank_check, ADD CHECK(bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE payout_statement_sync DROP CONSTRAINT payout_statement_sync_bank_check, ADD CHECK(bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE exchange_deals DROP CONSTRAINT exchange_deals_payout_bank_check, ADD CHECK(payout_bank IN ('tochka','tbank','sber','kontur'));
ALTER TABLE exchange_agent_invoices DROP CONSTRAINT exchange_agent_invoices_bank_check, ADD CHECK(bank IN ('tochka','tbank','sber','kontur'));

-- Collection accounts are independent of acquiring terminals and signed mandates.
CREATE TABLE settlement_profiles(
 revision bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 owner_id uuid NOT NULL REFERENCES users,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 base text NOT NULL CHECK(base IN ('tbank','tochka','sber','kontur')),
 market text NOT NULL CHECK(market IN ('inherit','tbank','tochka','sber','kontur')),
 support text NOT NULL CHECK(support IN ('inherit','tbank','tochka','sber','kontur')),
 exchange text NOT NULL CHECK(exchange IN ('inherit','tbank','tochka','sber','kontur')),
 accounts jsonb NOT NULL,
 proposal text NOT NULL CHECK(proposal IN ('none','tochka','cloudpayments','sber','tbank')),
 proposal_scope text NOT NULL CHECK(proposal_scope IN ('all','market','exchange','support'))
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON settlement_profiles FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE TABLE settlement_bindings(
 scope text NOT NULL CHECK(scope IN ('market','support','exchange')),
 entity uuid NOT NULL, revision bigint NOT NULL REFERENCES settlement_profiles,
 bank text NOT NULL CHECK(bank IN ('tochka','tbank','sber','kontur')),
 PRIMARY KEY(scope,entity)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON settlement_bindings FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
CREATE FUNCTION bind_settlement_profile() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE p settlement_profiles; channel text; area text:=TG_ARGV[0];
BEGIN
 SELECT * INTO p FROM settlement_profiles ORDER BY revision DESC LIMIT 1;
 IF NOT FOUND THEN RETURN NEW; END IF;
 channel=coalesce(nullif(to_jsonb(p)->>area,'inherit'),p.base);
 IF area='exchange' THEN
   IF NEW.settlement_channel<>'agent_transfer' THEN RETURN NEW; END IF;
   UPDATE exchange_deals SET payout_bank=channel WHERE id=NEW.id;
 END IF;
 INSERT INTO settlement_bindings VALUES(area,NEW.id,p.revision,channel);
 RETURN NEW;
END $$;
CREATE TRIGGER route_exchange AFTER INSERT ON exchange_deals FOR EACH ROW EXECUTE FUNCTION bind_settlement_profile('exchange');
CREATE TRIGGER route_support AFTER INSERT ON module_subscriptions FOR EACH ROW EXECUTE FUNCTION bind_settlement_profile('support');
CREATE TRIGGER route_market AFTER INSERT ON orders FOR EACH ROW WHEN(NEW.provider<>'free') EXECUTE FUNCTION bind_settlement_profile('market');
CREATE VIEW agent_bill_accounts AS
 SELECT b.entity AS deal_id,b.bank,p.accounts->b.bank->>'bik' AS bik,p.accounts->b.bank->>'account' AS account
 FROM settlement_bindings b JOIN settlement_profiles p USING(revision) WHERE b.scope='exchange';
CREATE FUNCTION check_agent_bill_bank() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM agent_bill_accounts a WHERE a.deal_id=NEW.deal_id
 AND (a.bank,a.bik,a.account) IS DISTINCT FROM (NEW.bank,NEW.bik,NEW.account))
 THEN RAISE EXCEPTION 'Payment account mismatch' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER freeze_bank BEFORE INSERT ON exchange_agent_invoices FOR EACH ROW EXECUTE FUNCTION check_agent_bill_bank();
