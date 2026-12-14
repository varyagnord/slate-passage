ALTER TABLE promotion_visitors
    ADD COLUMN IF NOT EXISTS utm_source text,
    ADD COLUMN IF NOT EXISTS utm_medium text,
    ADD COLUMN IF NOT EXISTS utm_campaign text,
    ADD COLUMN IF NOT EXISTS utm_content text,
    ADD COLUMN IF NOT EXISTS utm_term text,
    ADD COLUMN IF NOT EXISTS landing_path text;

ALTER TABLE promotion_orders
    ADD COLUMN IF NOT EXISTS checkout_utm_source text,
    ADD COLUMN IF NOT EXISTS checkout_utm_medium text,
    ADD COLUMN IF NOT EXISTS checkout_utm_campaign text;

CREATE OR REPLACE VIEW promotion_order_attribution AS
 SELECT a.order_id,
        v.id AS visitor_id,
        CASE WHEN a.attribution_latched THEN a.checkout_yclid ELSE v.yclid END AS yclid,
        CASE WHEN NOT a.attribution_latched THEN v.client_id
             WHEN a.checkout_client_id IS NOT NULL THEN a.checkout_client_id
             WHEN a.checkout_yclid IS NOT DISTINCT FROM v.yclid THEN v.client_id END AS client_id,
        CASE WHEN a.attribution_latched THEN coalesce(a.checkout_utm_source, v.utm_source) ELSE v.utm_source END AS utm_source,
        CASE WHEN a.attribution_latched THEN coalesce(a.checkout_utm_medium, v.utm_medium) ELSE v.utm_medium END AS utm_medium,
        CASE WHEN a.attribution_latched THEN coalesce(a.checkout_utm_campaign, v.utm_campaign) ELSE v.utm_campaign END AS utm_campaign
 FROM promotion_orders a JOIN promotion_visitors v ON v.id=a.visitor_id
 WHERE v.revoked_at IS NULL AND v.expires_at>now() AND v.policy_version='analytics-1';

-- Enqueue CRM orders when either ClientId or Yclid is present so fast ad-click
-- purchases get a grace window for delayed ClientId capture before falling back
-- to offline conversion upload by Yclid.
CREATE OR REPLACE FUNCTION promotion_route_crm_payment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status='pending' AND NEW.status='paid' AND NEW.total_kopecks>0 AND NEW.provider<>'free' THEN
        INSERT INTO promotion_crm_orders(order_id,visitor_id,counter)
        SELECT NEW.id,a.visitor_id,c.resource::bigint
        FROM promotion_order_attribution a
        JOIN promotion_connections c ON c.provider='metrika' AND c.credentials IS NOT NULL
        WHERE a.order_id=NEW.id
          AND (a.client_id IS NOT NULL OR a.yclid IS NOT NULL)
          AND c.resource ~ '^[1-9][0-9]{0,9}$'
          AND EXISTS (SELECT FROM site_settings WHERE key='promotion_crm_enabled' AND value='true'::jsonb)
          AND EXISTS (SELECT FROM site_settings WHERE key='promotion_metrika_live' AND value='true'::jsonb)
          AND NOT EXISTS (SELECT FROM cloudpayments_orders p WHERE p.order_id=NEW.id AND (p.is_test OR p.smoke))
          AND NOT EXISTS (SELECT FROM business_orders b WHERE b.order_id=NEW.id AND b.is_test)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NEW;
END $$;

CREATE INDEX IF NOT EXISTS promotion_events_pending_due
    ON promotion_events(due_at, event_key)
    WHERE status='pending';
