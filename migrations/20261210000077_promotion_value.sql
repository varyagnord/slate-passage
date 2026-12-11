CREATE TABLE promotion_bank_costs (
    order_id uuid PRIMARY KEY REFERENCES orders(id) ON DELETE CASCADE,
    acquiring_kopecks bigint NOT NULL CHECK (acquiring_kopecks >= 0),
    refund_total_kopecks bigint NOT NULL CHECK (refund_total_kopecks >= 0),
    evidence text NOT NULL CHECK (length(btrim(evidence)) BETWEEN 4 AND 160),
    actor_id uuid REFERENCES users(id) ON DELETE SET NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS promotion_ledger_order ON ledger_entries(order_id)
    WHERE user_id IS NULL AND entry_type IN ('direct_sale_revenue','platform_fee','platform_fee_15pct','refund_debit');

CREATE VIEW promotion_order_value AS
 SELECT o.id, o.created_at, o.paid_at, o.status, o.total_kopecks AS gross,
        refunds.amount AS refunded, ledger.net AS platform_net, costs.amount AS acquiring,
        CASE WHEN ledger.complete AND costs.amount IS NOT NULL
             THEN ledger.net - costs.amount END AS contribution
 FROM orders o
 LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
 LEFT JOIN business_orders b ON b.order_id=o.id
 LEFT JOIN promotion_bank_costs manual ON manual.order_id=o.id
 LEFT JOIN npd_settlement_items bank ON bank.order_id=o.id
 CROSS JOIN LATERAL (
     SELECT CASE WHEN o.status='refunded' THEN o.total_kopecks ELSE
          least(o.total_kopecks,coalesce(sum(r.amount_kopecks),0)) END::bigint AS amount
       FROM marketplace_refund_operations r WHERE r.order_id=o.id
 ) refunds
 CROSS JOIN LATERAL (
     SELECT coalesce(sum(l.amount_kopecks),0)::bigint AS net,
         count(*) FILTER (WHERE l.entry_type<>'refund_debit') =
             (SELECT count(*) FROM order_items i WHERE i.order_id=o.id)
             AND count(*) FILTER (WHERE l.entry_type<>'refund_debit') > 0
             AND (refunds.amount=0 OR EXISTS (SELECT FROM ledger_entries r
                 WHERE r.order_id=o.id AND r.user_id IS NULL AND r.entry_type='refund_debit')) AS complete
     FROM ledger_entries l WHERE l.order_id=o.id AND l.user_id IS NULL
       AND l.entry_type IN ('direct_sale_revenue','platform_fee','platform_fee_15pct','refund_debit')
 ) ledger
 CROSS JOIN LATERAL (
   SELECT CASE WHEN manual.refund_total_kopecks=refunds.amount THEN manual.acquiring_kopecks
          WHEN refunds.amount=0 AND bank.gross=o.total_kopecks THEN bank.acquiring_fee END AS amount
 ) costs
 WHERE o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND o.total_kopecks>0 AND o.provider<>'free'
   AND NOT (coalesce(c.is_test,false) OR coalesce(c.smoke,false) OR coalesce(b.is_test,false));

ALTER TABLE promotion_orders
    ADD COLUMN attribution_latched boolean NOT NULL DEFAULT false,
    ADD COLUMN checkout_yclid text,
    ADD COLUMN checkout_client_id text;

CREATE VIEW promotion_order_attribution AS
 SELECT a.order_id,v.id AS visitor_id,
        CASE WHEN a.attribution_latched THEN a.checkout_yclid ELSE v.yclid END AS yclid,
        CASE WHEN NOT a.attribution_latched THEN v.client_id
             WHEN a.checkout_client_id IS NOT NULL THEN a.checkout_client_id
             WHEN a.checkout_yclid IS NOT DISTINCT FROM v.yclid THEN v.client_id END AS client_id
 FROM promotion_orders a JOIN promotion_visitors v ON v.id=a.visitor_id
 WHERE v.revoked_at IS NULL AND v.expires_at>now() AND v.policy_version='analytics-1';

CREATE TABLE promotion_crm_orders (
    order_id uuid PRIMARY KEY REFERENCES orders(id) ON DELETE CASCADE,
    visitor_id uuid REFERENCES promotion_visitors(id) ON DELETE SET NULL,
    counter bigint NOT NULL CHECK (counter>0),
    last_sent jsonb,
    attempt_payload jsonb,
    uploading_id text,
    status text NOT NULL DEFAULT 'pending'
      CHECK (status IN ('pending','uploaded','unknown','rejected','skipped')),
    checked_at timestamptz NOT NULL DEFAULT now(),
    due_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX promotion_crm_due ON promotion_crm_orders(due_at,order_id)
    WHERE status IN ('pending','uploaded');

CREATE FUNCTION promotion_route_crm_payment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status='pending' AND NEW.status='paid' AND NEW.total_kopecks>0 AND NEW.provider<>'free' THEN
        INSERT INTO promotion_crm_orders(order_id,visitor_id,counter)
        SELECT NEW.id,a.visitor_id,c.resource::bigint
        FROM promotion_order_attribution a
        JOIN promotion_connections c ON c.provider='metrika' AND c.credentials IS NOT NULL
        WHERE a.order_id=NEW.id AND a.client_id IS NOT NULL AND c.resource ~ '^[1-9][0-9]{0,9}$'
          AND EXISTS (SELECT FROM site_settings WHERE key='promotion_crm_enabled' AND value='true'::jsonb)
          AND EXISTS (SELECT FROM site_settings WHERE key='promotion_metrika_live' AND value='true'::jsonb)
          AND NOT EXISTS (SELECT FROM cloudpayments_orders p WHERE p.order_id=NEW.id AND (p.is_test OR p.smoke))
          AND NOT EXISTS (SELECT FROM business_orders b WHERE b.order_id=NEW.id AND b.is_test)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER promotion_order_crm AFTER UPDATE OF status ON orders
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION promotion_route_crm_payment();

CREATE FUNCTION promotion_recheck_crm_value() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE promotion_crm_orders SET due_at=now()
    WHERE order_id=NEW.order_id AND status IN ('pending','uploaded') AND due_at>now();
    RETURN NEW;
END $$;

CREATE TRIGGER promotion_crm_value_ledger AFTER INSERT ON ledger_entries
    FOR EACH ROW WHEN (NEW.user_id IS NULL AND NEW.entry_type IN
        ('direct_sale_revenue','platform_fee','platform_fee_15pct','refund_debit'))
    EXECUTE FUNCTION promotion_recheck_crm_value();
CREATE TRIGGER promotion_crm_value_card_refund AFTER INSERT ON cloudpayments_refunds
    FOR EACH ROW EXECUTE FUNCTION promotion_recheck_crm_value();
CREATE TRIGGER promotion_crm_value_bank_refund AFTER INSERT ON npd_bank_refunds
    FOR EACH ROW EXECUTE FUNCTION promotion_recheck_crm_value();
CREATE TRIGGER promotion_crm_value_reconciliation AFTER INSERT ON npd_settlement_items
    FOR EACH ROW EXECUTE FUNCTION promotion_recheck_crm_value();
