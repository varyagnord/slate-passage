-- Push seller and module predicates into each branch. Preserve old single-order debit keys.
SET LOCAL lock_timeout = '3s';
CREATE FUNCTION author_trades(owner_id uuid, product_id uuid)
RETURNS TABLE(seller_id uuid,module_id uuid,order_id uuid,reference text,at timestamptz,kind text,qty integer,gross bigint,refund bigint,credit bigint)
LANGUAGE sql STABLE SECURITY INVOKER AS $trades$
WITH eligible AS MATERIALIZED (
 SELECT i.id,i.module_id,i.seller_id,i.order_id,i.qty,i.line_total_kopecks,i.refunded_by,o.paid_at FROM order_items i JOIN orders o ON o.id=i.order_id JOIN modules m ON m.id=i.module_id
 LEFT JOIN cloudpayments_orders c ON c.order_id=o.id LEFT JOIN business_orders b ON b.order_id=o.id
 WHERE (owner_id IS NULL OR i.seller_id=owner_id) AND (product_id IS NULL OR i.module_id=product_id) AND o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND NOT m.is_demo AND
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
 WHERE i.refunded_by IS NULL AND NOT EXISTS(SELECT 1 FROM order_items other WHERE other.order_id=i.order_id AND other.id<>i.id)
 GROUP BY i.seller_id,i.module_id,i.order_id,r.transaction_id,r.amount_kopecks
 UNION ALL
 SELECT i.seller_id,i.module_id,i.order_id,r.transaction_id||':'||i.id,
        coalesce(r.occurred_at,min(l.created_at)),'refund',0,0::bigint,i.line_total_kopecks,
        coalesce(sum(l.amount_kopecks) FILTER(WHERE l.user_id=i.seller_id),0)::bigint
 FROM eligible i JOIN cloudpayments_refunds r ON r.transaction_id=i.refunded_by AND r.order_id=i.order_id
 JOIN ledger_entries l ON l.order_id=i.order_id AND l.idempotency_key IN
 ('cloud-refund:'||i.refunded_by||':'||i.id||':seller','cloud-refund:'||i.refunded_by||':'||i.id||':platform')
 WHERE i.refunded_by IS NOT NULL
 GROUP BY i.seller_id,i.module_id,i.order_id,i.id,r.transaction_id,r.occurred_at,i.line_total_kopecks;
$trades$;
CREATE OR REPLACE VIEW seller_trade_operations AS SELECT * FROM author_trades(NULL,NULL);
