CREATE TABLE download_tracking (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), started_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO download_tracking DEFAULT VALUES;
CREATE TABLE previous_paid_downloads AS
    SELECT module_id,seller_id,sum(downloads_count)::bigint total FROM order_items
    WHERE downloads_count>0 GROUP BY module_id,seller_id;
CREATE UNIQUE INDEX previous_download_owner ON previous_paid_downloads(seller_id,module_id);
CREATE TABLE module_file_issues (
    id uuid PRIMARY KEY, occurred_at timestamptz NOT NULL DEFAULT now(),
    module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
    seller_id uuid NOT NULL REFERENCES users, file_id uuid NOT NULL,
    version text NOT NULL, label text NOT NULL, free boolean NOT NULL
);
CREATE TABLE module_issue_days (
    seller_id uuid NOT NULL, module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
    day date NOT NULL, version text NOT NULL, label text NOT NULL, free boolean NOT NULL,
    total bigint NOT NULL, PRIMARY KEY(seller_id,module_id,day,version,label,free)
);
CREATE FUNCTION tally_file_issue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO module_issue_days VALUES(NEW.seller_id,NEW.module_id,(NEW.occurred_at AT TIME ZONE 'Europe/Moscow')::date,NEW.version,NEW.label,NEW.free,1)
 ON CONFLICT(seller_id,module_id,day,version,label,free) DO UPDATE SET total=module_issue_days.total+1;
 RETURN NEW;
END $$;
CREATE TRIGGER tally_file_issue AFTER INSERT ON module_file_issues FOR EACH ROW EXECUTE FUNCTION tally_file_issue();
CREATE TABLE buyer_free_modules (
    buyer_id uuid REFERENCES users ON DELETE CASCADE,module_id uuid REFERENCES modules ON DELETE CASCADE,
    last_issued timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(buyer_id,module_id)
);
CREATE INDEX buyer_library_recent ON buyer_free_modules(buyer_id,last_issued DESC);
-- Amounts come from the frozen order lines and immutable accounting entries.
-- Cloud refunds are currently for single-line orders. Never attribute a whole
-- refund to each individual seller in a multi-line order.
CREATE VIEW seller_trade_operations AS
 WITH eligible AS (
 SELECT i.*,o.paid_at FROM order_items i JOIN orders o ON o.id=i.order_id JOIN modules m ON m.id=i.module_id
 LEFT JOIN cloudpayments_orders c ON c.order_id=o.id LEFT JOIN business_orders b ON b.order_id=o.id
 WHERE o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND NOT m.is_demo AND
 ((o.provider='cloudpayments' AND NOT c.is_test AND NOT c.smoke) OR (o.provider='bank_invoice' AND NOT b.is_test AND b.reconciliation='verified'))
 )
 SELECT i.seller_id,i.module_id,i.order_id,i.id::text AS reference,i.paid_at AS at,'sale'::text AS kind,i.qty,
 i.line_total_kopecks AS gross,0::bigint AS refund,coalesce(l.amount_kopecks,0) AS credit
 FROM eligible i LEFT JOIN ledger_entries l ON l.idempotency_key=i.id::text||':seller_pending_credit' AND l.user_id=i.seller_id
 UNION ALL
 SELECT i.seller_id,i.module_id,i.order_id,r.transaction_id,min(l.created_at),'refund',0,0,r.amount_kopecks,
 coalesce(sum(l.amount_kopecks) FILTER(WHERE l.user_id=i.seller_id),0)::bigint
 FROM eligible i JOIN cloudpayments_refunds r ON i.order_id=r.order_id
 JOIN ledger_entries l ON l.order_id=i.order_id AND l.idempotency_key IN
 ('cloud-refund:'||r.transaction_id||':direct','cloud-refund:'||r.transaction_id||':seller','cloud-refund:'||r.transaction_id||':platform')
 WHERE NOT EXISTS(SELECT 1 FROM order_items other WHERE other.order_id=i.order_id AND other.id<>i.id)
 GROUP BY i.seller_id,i.module_id,i.order_id,r.transaction_id,r.amount_kopecks;
