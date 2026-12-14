-- Existing sellers have not consented to modifying their archives.
ALTER TABLE modules ALTER COLUMN watermark_enabled SET DEFAULT false;
UPDATE modules SET watermark_enabled=false WHERE watermark_enabled;

ALTER TABLE module_subscriptions
 ALTER COLUMN auto_renew SET DEFAULT false,
 DROP CONSTRAINT module_subscriptions_payment_provider_check,
 ADD CONSTRAINT supported_renewal_provider CHECK
 (payment_provider IN ('bank_invoice','cloudpayments','tbank','tochka','yookassa')),
 ADD COLUMN mandate_at timestamptz,
 ADD COLUMN mandate_amount bigint,
 ADD COLUMN mandate_interval text CHECK (mandate_interval IN ('monthly','quarterly','yearly')),
 ADD COLUMN renewal_anchor timestamptz;
UPDATE module_subscriptions SET auto_renew=false WHERE auto_renew;
ALTER TABLE module_subscriptions ADD CONSTRAINT explicit_auto_renewal CHECK
 (NOT auto_renew OR (payment_provider <> 'bank_invoice' AND mandate_at IS NOT NULL
 AND mandate_amount IS NOT NULL AND mandate_amount=price_kopecks AND price_kopecks>0
 AND mandate_interval IS NOT NULL AND octet_length(coalesce(payment_token_cipher,''::bytea))>0));

ALTER TABLE subscription_invoices
 ADD COLUMN provider text,
 ADD COLUMN voided_at timestamptz,
 ADD CONSTRAINT renewal_tx_reference CHECK (provider_tx_id IS NULL OR
 (provider IS NOT NULL AND btrim(provider_tx_id) <> '')) NOT VALID;
CREATE UNIQUE INDEX renewal_tx_once ON subscription_invoices(provider,provider_tx_id)
 WHERE provider_tx_id IS NOT NULL;
CREATE UNIQUE INDEX renewal_period_once ON subscription_invoices(subscription_id,period_start);
CREATE FUNCTION stop_renewal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT NEW.auto_renew OR NEW.status IN ('paused','canceled','expired') THEN
   NEW.auto_renew=false;
   NEW.next_charge_at=NULL;
   NEW.payment_token_cipher=NULL;
   UPDATE subscription_invoices SET voided_at=now()
    WHERE subscription_id=NEW.id AND status='pending' AND voided_at IS NULL;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER stop_renewal BEFORE UPDATE OF status,auto_renew ON module_subscriptions
 FOR EACH ROW EXECUTE FUNCTION stop_renewal();
