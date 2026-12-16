-- A restricted customer cohort does not make an acquiring transaction fictitious.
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
 AND NOT EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.id<>i.id);
