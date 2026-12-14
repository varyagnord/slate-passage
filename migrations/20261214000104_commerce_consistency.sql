-- Freeze the licensing decision at checkout. Existing orders retain legacy fulfilment.
ALTER TABLE order_items
 ADD COLUMN IF NOT EXISTS builtin_license boolean NOT NULL DEFAULT false,
 ADD COLUMN IF NOT EXISTS license_subdomains boolean NOT NULL DEFAULT false;
ALTER TABLE seller_webhook_deliveries DROP CONSTRAINT IF EXISTS seller_webhook_deliveries_event_type_check;
ALTER TABLE seller_webhook_deliveries ADD CONSTRAINT seller_webhook_deliveries_event_type_check
 CHECK(event_type IN ('order.paid','order.refunded','webhook.test','license.domains_assigned',
 'subscription.created','subscription.renewed','subscription.paused','subscription.canceled',
 'subscription.past_due','subscription.expired','subscription.refunded')) NOT VALID;
ALTER TABLE seller_webhook_deliveries VALIDATE CONSTRAINT seller_webhook_deliveries_event_type_check;

CREATE INDEX IF NOT EXISTS license_grants_by_order ON license_grants(order_id) WHERE status <> 'revoked';
CREATE INDEX IF NOT EXISTS license_grants_by_buyer ON license_grants(buyer_id,created_at DESC) WHERE status <> 'revoked';
CREATE INDEX IF NOT EXISTS subscription_by_license ON module_subscriptions(license_id) WHERE license_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS activation_item_latest ON marketplace_activation_events(item_id,id DESC) INCLUDE (kind);

-- All refund paths, including reconciliation of bank payments, share this invariant.
CREATE OR REPLACE FUNCTION revoke_refunded_grants() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE license_grants SET status='revoked',rev_epoch=rev_epoch+1,updated_at=now()
 WHERE order_id=NEW.id AND status<>'revoked';
 UPDATE module_subscriptions SET status='canceled',auto_renew=false,canceled_at=now(),updated_at=now()
 WHERE initial_order_id=NEW.id AND status NOT IN ('canceled','expired');
 RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER revoke_refunded_grants AFTER UPDATE OF status ON orders
 FOR EACH ROW WHEN (NEW.status='refunded' AND OLD.status IS DISTINCT FROM NEW.status)
 EXECUTE FUNCTION revoke_refunded_grants();
