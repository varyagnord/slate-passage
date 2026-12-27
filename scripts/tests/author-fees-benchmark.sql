-- Only on a disposable test database populated by migrations. No persistent data changes.
BEGIN;
SET LOCAL lock_timeout='1s';
CREATE TEMP TABLE picks AS SELECT id as product, seller_id as author FROM modules WHERE is_demo ORDER BY id LIMIT 1;
INSERT INTO author_launch_program(slot_number,seller_id,invite_code,stage1_ends_at,stage2_ends_at,first_published_at)
SELECT 1,author,'TEST-COMMISSION',now()+interval '90 days',now()+interval '360 days',now() FROM picks;
CREATE TEMP TABLE items AS SELECT uuidv7() sale,g FROM generate_series(1,10000)g;
INSERT INTO orders (id,buyer_id,provider,total_kopecks,status,paid_at) SELECT sale,(select id from users limit 1),'cloudpayments',100000,'paid',now() FROM items;
INSERT INTO order_items (order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,applied_fee_bps,commission_reason,referral_payout_capped,partner_cap_bps)
SELECT sale,product,author,100000,100000,0,100000,0,CASE WHEN g<=10 THEN 'promo_zero_per_module_1_10' ELSE 'standard' END,true,5000 FROM items,picks;
ANALYZE order_items;
ANALYZE orders;
ANALYZE author_launch_program;
SELECT author,product FROM picks \gset
DROP INDEX idx_order_items_promo_zero_quota;
EXPLAIN (ANALYZE,BUFFERS) SELECT count(*),sum(line_total_kopecks) FROM author_quota_items WHERE seller_id=:'author' AND module_id=:'product';
CREATE INDEX idx_order_items_promo_zero_quota ON order_items(seller_id,module_id) INCLUDE(order_id,line_total_kopecks) WHERE refunded_by IS NULL AND commission_reason LIKE 'promo_zero_%' AND line_total_kopecks>0;
EXPLAIN (ANALYZE,BUFFERS) SELECT count(*),sum(line_total_kopecks) FROM author_quota_items WHERE seller_id=:'author' AND module_id=:'product';
ROLLBACK;
