-- A release earns its date on approval, not on upload. Existing sales keep all updates.
SET LOCAL lock_timeout='3s';
ALTER TABLE modules
    ADD COLUMN update_months smallint CHECK (update_months BETWEEN 1 AND 120),
    ADD COLUMN support_months smallint NOT NULL DEFAULT 3 CHECK (support_months BETWEEN 0 AND 120);
ALTER TABLE order_items
    ADD COLUMN update_months smallint CHECK (update_months BETWEEN 1 AND 120),
    ADD COLUMN support_months smallint CHECK (support_months BETWEEN 0 AND 120);
CREATE FUNCTION snapshot_module_terms() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='UPDATE' THEN
   IF (NEW.support_months,NEW.update_months) IS DISTINCT FROM (OLD.support_months,OLD.update_months)
   THEN RAISE EXCEPTION 'Immutable order terms'; END IF;
 ELSE
   SELECT m.support_months,m.update_months INTO STRICT NEW.support_months,NEW.update_months
     FROM modules m WHERE id=NEW.module_id FOR SHARE;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER order_module_terms BEFORE INSERT OR UPDATE OF support_months,update_months
 ON order_items FOR EACH ROW EXECUTE FUNCTION snapshot_module_terms();

ALTER TABLE module_releases ADD COLUMN available_since timestamptz;
UPDATE module_releases SET available_since=coalesce(reviewed_at,created_at) WHERE release_status='approved';
CREATE FUNCTION date_module_release() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.release_status='approved' THEN
   IF TG_OP='INSERT' OR OLD.release_status IS DISTINCT FROM 'approved'
       OR (OLD.sha256_hex,OLD.version) IS DISTINCT FROM (NEW.sha256_hex,NEW.version)
   THEN NEW.available_since=clock_timestamp();
   ELSE NEW.available_since=OLD.available_since; END IF;
 ELSE NEW.available_since=NULL; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER date_approved_release BEFORE INSERT OR UPDATE ON module_releases
 FOR EACH ROW EXECUTE FUNCTION date_module_release();
CREATE INDEX approved_access_releases ON module_releases(module_id,available_since DESC,id)
 WHERE release_status='approved';
CREATE INDEX press_news_module ON press_events(news_id,module_id) WHERE news_id IS NOT NULL;
CREATE INDEX subscription_access ON module_subscriptions(buyer_id,module_id,id);
CREATE INDEX paid_subscription_period ON subscription_invoices(subscription_id,period_end DESC)
 WHERE status='paid' AND NOT is_test;
ALTER TABLE archive_watermark_issues ADD COLUMN package_code text;
-- Never infer paid service from pending, test or refunded invoices. The right to
-- download versions already earned survives the end of a paid updates period.
CREATE FUNCTION purchase_access(product uuid, customer uuid)
RETURNS TABLE(item uuid, order_id uuid, updates_until timestamptz, support_until timestamptz,
              included_support smallint, included_updates smallint)
LANGUAGE sql STABLE STRICT AS $$
 WITH purchases AS MATERIALIZED (
   SELECT i.id,o.id AS ord,o.paid_at,i.update_months,i.support_months,
     CASE WHEN i.update_months IS NULL THEN 'infinity'::timestamptz ELSE
       ((o.paid_at AT TIME ZONE 'Europe/Moscow')+make_interval(months=>i.update_months)) AT TIME ZONE 'Europe/Moscow' END AS upd,
     CASE WHEN i.support_months>0 THEN
       ((o.paid_at AT TIME ZONE 'Europe/Moscow')+make_interval(months=>i.support_months)) AT TIME ZONE 'Europe/Moscow' END AS sup
   FROM order_items i JOIN orders o ON o.id=i.order_id
   LEFT JOIN cloudpayments_orders p ON p.order_id=o.id
   LEFT JOIN business_orders b ON b.order_id=o.id
   WHERE i.module_id=product AND o.buyer_id=customer AND i.refunded_by IS NULL
     AND o.status='paid' AND o.paid_at IS NOT NULL
     AND ((o.provider='cloudpayments' AND NOT p.is_test)
       OR (o.provider='bank_invoice' AND NOT b.is_test AND b.reconciliation='verified'))
 ), extensions AS (
   SELECT max(v.period_end) FILTER (WHERE t.billing_model='updates_support'
           AND t.price_kopecks>coalesce(t.support_kopecks,0)
           AND EXISTS(SELECT FROM purchases x WHERE x.ord=s.initial_order_id OR x.id=g.order_item_id)) AS upd,
          max(v.period_end) FILTER (WHERE t.support_kopecks>0) AS sup
   FROM module_subscriptions s JOIN module_subscription_plans t
     ON (t.id,t.module_id,t.seller_id)=(s.plan_id,s.module_id,s.seller_id)
   JOIN subscription_invoices v ON v.subscription_id=s.id AND v.status='paid' AND NOT v.is_test
       AND v.paid_at IS NOT NULL AND v.voided_at IS NULL AND v.period_start<=now()
   LEFT JOIN license_grants g ON g.id=s.license_id AND g.buyer_id=customer AND g.module_id=product AND g.status<>'revoked'
   WHERE s.module_id=product AND s.buyer_id=customer
 )
 SELECT x.id,x.ord,greatest(x.upd,e.upd),greatest((SELECT max(sup) FROM purchases),e.sup),
        x.support_months,x.update_months
 FROM purchases x CROSS JOIN extensions e
 ORDER BY x.upd DESC,x.paid_at DESC,x.id LIMIT 1
$$;
