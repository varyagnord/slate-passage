ALTER TABLE order_items ADD COLUMN receipt_position integer CHECK(receipt_position BETWEEN 0 AND 11);
CREATE UNIQUE INDEX receipt_line ON order_items(order_id,receipt_position) WHERE receipt_position IS NOT NULL;
ALTER TABLE order_items ADD COLUMN refunded_by text REFERENCES cloudpayments_refunds(transaction_id);
CREATE INDEX refunded_lines ON order_items(refunded_by) WHERE refunded_by IS NOT NULL;
ALTER TABLE cloudpayments_refund_requests ADD COLUMN selected_items uuid[] NOT NULL DEFAULT '{}';

-- Preserve single-line accounting including legacy partial amounts.
CREATE OR REPLACE VIEW cp_expected AS
 SELECT o.id AS sale,o.external_payment_id AS operation,o.total_kopecks AS gross,i.sale_legal_model AS model,
 CASE i.sale_legal_model WHEN 'direct_platform' THEN o.total_kopecks
 WHEN 'agent' THEN CASE WHEN i.seller_agreement_id IS NOT NULL AND i.seller_net_kopecks+i.platform_fee_kopecks=o.total_kopecks THEN i.platform_fee_kopecks END END AS income
 FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id JOIN order_items i ON i.order_id=o.id
 WHERE o.provider='cloudpayments' AND o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL AND NOT p.is_test
 AND i.line_total_kopecks=o.total_kopecks AND NOT EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.id<>i.id)
 UNION ALL
 SELECT o.id,f.transaction_id,-f.amount_kopecks,i.sale_legal_model,
 CASE i.sale_legal_model WHEN 'direct_platform' THEN -f.amount_kopecks WHEN 'agent' THEN
 CASE WHEN a.amount_kopecks+d.amount_kopecks=-f.amount_kopecks THEN a.amount_kopecks END END
 FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id JOIN order_items i ON i.order_id=o.id JOIN cloudpayments_refunds f ON f.order_id=o.id
 LEFT JOIN ledger_entries a ON a.order_id=o.id AND a.idempotency_key='cloud-refund:'||f.transaction_id||':platform' AND a.user_id IS NULL
 LEFT JOIN ledger_entries d ON d.order_id=o.id AND d.idempotency_key='cloud-refund:'||f.transaction_id||':seller' AND d.user_id=i.seller_id
 WHERE o.provider='cloudpayments' AND o.paid_at IS NOT NULL AND NOT p.is_test
 AND NOT EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.id<>i.id)
UNION ALL
SELECT o.id,e.operation,e.gross,
 CASE WHEN bool_and(i.sale_legal_model='direct_platform') THEN 'direct_platform'
      WHEN bool_and(i.sale_legal_model='agent') THEN 'agent' ELSE 'mixed' END,
 CASE WHEN sum(i.line_total_kopecks)=abs(e.gross)
       AND bool_and(i.receipt_position IS NOT NULL AND (i.sale_legal_model='direct_platform' OR
       (i.sale_legal_model='agent' AND i.seller_agreement_id IS NOT NULL AND i.seller_net_kopecks+i.platform_fee_kopecks=i.line_total_kopecks)))
 THEN sign(e.gross)::bigint * sum(CASE WHEN i.sale_legal_model='direct_platform' THEN i.line_total_kopecks ELSE i.platform_fee_kopecks END)::bigint END
FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
CROSS JOIN LATERAL (
 SELECT o.external_payment_id AS operation,o.total_kopecks AS gross
 UNION ALL SELECT f.transaction_id,-f.amount_kopecks FROM cloudpayments_refunds f WHERE f.order_id=o.id
) e
JOIN order_items i ON i.order_id=o.id AND (e.gross>0 OR i.refunded_by=e.operation)
WHERE o.status IN ('paid','refunded') AND o.paid_at IS NOT NULL AND NOT p.is_test AND p.fiscal_source='mspos'
 AND EXISTS(SELECT FROM order_items t WHERE t.order_id=o.id AND t.receipt_position=1)
GROUP BY o.id,e.operation,e.gross;

-- Source balances for the shadow reconciliation. Keep maturity on the original
-- credit. Attribute refunds to that same sale rather than delaying every debit.
CREATE OR REPLACE VIEW payout_sale_balances AS
WITH eligible AS (
 SELECT i.id AS item_id,i.order_id,i.seller_id,i.sale_legal_model,i.seller_agreement_id,
        o.provider AS source,o.paid_at,b.reconciliation,i.line_total_kopecks,i.seller_net_kopecks,
        i.platform_fee_kopecks,i.applied_fee_bps,o.buyer_kind
 FROM order_items i JOIN orders o ON o.id=i.order_id JOIN modules m ON m.id=i.module_id
 LEFT JOIN cloudpayments_orders c ON c.order_id=o.id
 LEFT JOIN business_orders b ON b.order_id=o.id
 WHERE o.paid_at IS NOT NULL AND o.status IN ('paid','refunded') AND NOT m.is_demo
 AND i.sale_legal_model<>'direct_platform'
 AND ((o.provider='cloudpayments' AND c.is_test=false AND c.smoke=false)
   OR (o.provider='bank_invoice' AND b.is_test=false))
)
SELECT e.*,l.available_after,coalesce(l.amount_kopecks,0) + debits.amount AS remaining,
 CASE WHEN EXISTS (SELECT FROM order_items i WHERE i.order_id=e.order_id AND i.id<>e.item_id)
           AND (NOT EXISTS(SELECT FROM order_items i WHERE i.id=e.item_id AND i.receipt_position IS NOT NULL)
             OR EXISTS(SELECT FROM order_items i WHERE i.order_id=e.order_id AND i.receipt_position IS NULL)
             OR NOT EXISTS(SELECT FROM cloudpayments_orders p WHERE p.order_id=e.order_id AND p.fiscal_source='mspos')
             OR EXISTS(SELECT FROM order_items i WHERE i.id=e.item_id AND
             (CASE WHEN i.refunded_by IS NULL THEN 0 ELSE -i.seller_net_kopecks END)<>debits.amount))
           THEN 'multi_line'
      WHEN e.source='bank_invoice' AND e.reconciliation<>'verified' THEN 'bank_review'
      WHEN l.id IS NULL OR l.amount_kopecks<>e.seller_net_kopecks THEN 'missing_credit'
      WHEN e.seller_agreement_id IS NULL OR e.sale_legal_model='legacy' THEN 'contract'
      WHEN EXISTS (SELECT FROM cloudpayments_refund_requests r WHERE r.order_id=e.order_id
                   AND r.status IN ('sending','sent','review')) THEN 'refund_pending'
      ELSE 'matched' END AS check_state
FROM eligible e LEFT JOIN ledger_entries l ON l.user_id=e.seller_id AND l.order_id=e.order_id
 AND l.entry_type='seller_pending_credit' AND l.idempotency_key=e.item_id::text||':seller_pending_credit'
CROSS JOIN LATERAL (SELECT coalesce(sum(d.amount_kopecks),0)::bigint AS amount FROM ledger_entries d
 WHERE d.user_id=e.seller_id AND d.order_id=e.order_id AND d.entry_type='refund_debit'
 AND (NOT EXISTS (SELECT FROM order_items sibling WHERE sibling.order_id=e.order_id AND sibling.id<>e.item_id)
      OR EXISTS(SELECT FROM order_items i WHERE i.id=e.item_id AND i.refunded_by IS NOT NULL
       AND d.idempotency_key='cloud-refund:'||i.refunded_by||':'||i.id||':seller'))) debits;

ALTER TABLE orders ADD COLUMN cart_digest bytea CHECK(octet_length(cart_digest)=32);
