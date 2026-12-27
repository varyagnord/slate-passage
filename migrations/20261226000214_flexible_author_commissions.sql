-- GR-05 + Direct Author Traffic: Flexible 0% Launch Quota (10 sales OR 30 000 RUB per module)
-- + Configurable Stage 1/2 Rates + 7% Direct Author Traffic + Margin Safeguards (v44)
SET LOCAL lock_timeout = '5s';

ALTER TABLE author_launch_program
    ADD COLUMN IF NOT EXISTS promo_zero_scope TEXT NOT NULL DEFAULT 'per_module'
        CHECK (promo_zero_scope IN ('per_module', 'per_seller', 'disabled')),
    ADD COLUMN IF NOT EXISTS promo_zero_sales_limit INTEGER NOT NULL DEFAULT 10
        CHECK (promo_zero_sales_limit BETWEEN 0 AND 500),
    ADD COLUMN IF NOT EXISTS promo_zero_gmv_cap_kopecks BIGINT NOT NULL DEFAULT 3000000
        CHECK (promo_zero_gmv_cap_kopecks BETWEEN 0 AND 100000000),
    ADD COLUMN IF NOT EXISTS promo_zero_days INTEGER NOT NULL DEFAULT 180
        CHECK (promo_zero_days BETWEEN 0 AND 1095),
    ADD COLUMN IF NOT EXISTS stage1_days INTEGER NOT NULL DEFAULT 90
        CHECK (stage1_days BETWEEN 0 AND 1095),
    ADD COLUMN IF NOT EXISTS stage2_days INTEGER NOT NULL DEFAULT 270
        CHECK (stage2_days BETWEEN 0 AND 1095),
    ADD COLUMN IF NOT EXISTS direct_traffic_fee_bps SMALLINT
        CHECK (direct_traffic_fee_bps BETWEEN 0 AND 5000),
    ADD COLUMN IF NOT EXISTS starts_on_first_publish BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS first_published_at TIMESTAMPTZ;

ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS seller_direct_ref_code TEXT NOT NULL DEFAULT ''
        CHECK (char_length(seller_direct_ref_code) <= 80);

ALTER TABLE order_items
    ADD COLUMN IF NOT EXISTS commission_reason TEXT NOT NULL DEFAULT ''
        CHECK (char_length(commission_reason) <= 120),
    ADD COLUMN IF NOT EXISTS referral_payout_capped BOOLEAN NOT NULL DEFAULT false;

-- PG19 partial covering index for quota lookup per (seller, module)
CREATE INDEX IF NOT EXISTS idx_order_items_promo_zero_quota
    ON order_items (seller_id, module_id)
    INCLUDE (order_id, line_total_kopecks)
    WHERE refunded_by IS NULL AND commission_reason LIKE 'promo_zero_%' AND line_total_kopecks>0;

CREATE INDEX IF NOT EXISTS idx_author_launch_program_active_seller
    ON author_launch_program (seller_id)
    WHERE status = 'active';

-- NULL means the seller follows the current platform policy. Existing orders keep their snapshots.
CREATE TABLE author_fee_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    referral_cookie_key bytea NOT NULL DEFAULT (uuid_send(gen_random_uuid()) || uuid_send(gen_random_uuid()))
        CHECK (octet_length(referral_cookie_key)=32),
    direct_traffic_fee_bps smallint NOT NULL DEFAULT 700 CHECK (direct_traffic_fee_bps BETWEEN 0 AND 5000),
    updated_at timestamptz NOT NULL DEFAULT now(),
    updated_by uuid REFERENCES users(id) ON DELETE SET NULL
);
INSERT INTO author_fee_policy DEFAULT VALUES;

ALTER TABLE order_items ADD COLUMN partner_cap_bps smallint NOT NULL DEFAULT 10000
    CHECK (partner_cap_bps BETWEEN 0 AND 10000);

-- An existing catalogue starts the window at enrolment. A new author starts on first publication.
UPDATE author_launch_program p SET first_published_at = started_at
WHERE EXISTS (SELECT FROM modules m WHERE m.seller_id=p.seller_id AND m.status='published' AND NOT m.is_demo);

CREATE FUNCTION mark_launch_publication() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE author_launch_program
       SET first_published_at=now()
     WHERE seller_id=NEW.seller_id AND first_published_at IS NULL AND starts_on_first_publish;
    RETURN NEW;
END $$;
CREATE TRIGGER mark_launch_publication AFTER INSERT OR UPDATE OF status,seller_id,is_demo ON modules
    FOR EACH ROW WHEN (NEW.status='published' AND NOT NEW.is_demo)
    EXECUTE FUNCTION mark_launch_publication();

CREATE VIEW live_commission_schedules AS
SELECT c.* FROM commission_schedules c
 WHERE c.effective_period @> now()
 AND NOT EXISTS (SELECT FROM author_launch_program p WHERE p.seller_id=c.scope_id
        AND p.status<>'active' AND c.id IN (p.stage1_schedule_id,p.stage2_schedule_id));

-- Same definition for seller dashboard and checkout. Reservations only live as long as
-- the provider will accept the payment. Confirmed payments and received deposits stay held.
CREATE VIEW author_quota_items AS
SELECT i.seller_id, i.module_id, i.order_id, i.line_total_kopecks, o.status='paid' AS paid
FROM order_items i
JOIN orders o ON o.id=i.order_id
JOIN author_launch_program p ON p.seller_id=i.seller_id AND p.status='active'
LEFT JOIN cloudpayments_orders cp ON cp.order_id=o.id
LEFT JOIN business_orders bo ON bo.order_id=o.id
WHERE i.refunded_by IS NULL AND i.line_total_kopecks>0
  AND i.commission_reason LIKE 'promo_zero_%'
  AND o.created_at>=p.started_at
  AND NOT coalesce(cp.is_test,false) AND NOT coalesce(cp.smoke,false) AND NOT coalesce(bo.is_test,false)
  AND (o.status='paid' OR (o.status='pending' AND
    (cp.expires_at>now() OR cp.checked_at IS NOT NULL OR bo.expires_at>now() OR bo.amount_received>0)));
-- Same priority and integer rounding as the regular checkout.
CREATE OR REPLACE FUNCTION snapshot_subscription_split() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rate integer;
BEGIN
 SELECT CASE WHEN NOT coalesce(f.is_agent_sale,false) THEN 0
 ELSE coalesce(u.staff_fee_bps,m.custom_commission_bps,(SELECT fee_bps FROM live_commission_schedules
   WHERE ((scope_kind='module' AND scope_id=m.id)
    OR (scope_kind='seller' AND scope_id=s.seller_id) OR (scope_kind='category' AND scope_id=m.category_id)
    OR scope_kind='global') ORDER BY scope_priority,id LIMIT 1),c.default_agent_fee_bps) END
 INTO STRICT rate FROM module_subscriptions s JOIN modules m ON m.id=s.module_id AND m.seller_id=s.seller_id
 JOIN users u ON u.id=s.seller_id LEFT JOIN marketplace_seller_fiscal f ON f.seller_id=u.id
 CROSS JOIN platform_fiscal_config c WHERE s.id=NEW.subscription_id AND c.singleton;
 NEW.platform_fee_kopecks:=trunc(NEW.amount_kopecks::numeric*rate/10000);
 NEW.seller_net_kopecks:=NEW.amount_kopecks-NEW.platform_fee_kopecks;
 RETURN NEW;
END $$;
