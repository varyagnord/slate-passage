WITH period AS (
 SELECT date_trunc('day',now(),'Europe/Moscow') - interval '29 days' AS start_at
), sold AS (
 SELECT i.seller_id, i.qty, o.buyer_id, o.id
 FROM orders o JOIN order_items i ON i.order_id=o.id
 JOIN modules m ON m.id=i.module_id AND NOT m.is_demo
 WHERE o.status='paid' AND o.paid_at>=(SELECT start_at FROM period)
 AND i.refunded_by IS NULL AND i.line_total_kopecks>0 AND i.seller_id<>$1
 AND NOT EXISTS (SELECT FROM cloudpayments_orders c WHERE c.order_id=o.id AND (c.is_test OR c.smoke))
), catalog AS (
 SELECT m.seller_id FROM modules m JOIN users u ON u.id=m.seller_id
 WHERE m.status='published' AND NOT m.is_demo AND m.seller_id<>$1
 AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
)
SELECT 'Оплаченные лицензии' AS label, coalesce(sum(qty),0)::bigint FROM sold
UNION ALL SELECT 'Заказы',count(DISTINCT id) FROM sold
UNION ALL SELECT 'Покупатели',count(DISTINCT buyer_id) FROM sold
UNION ALL SELECT 'Покупатели с повторным заказом',count(*) FROM (
 SELECT buyer_id FROM sold WHERE buyer_id IS NOT NULL GROUP BY buyer_id HAVING count(DISTINCT id)>1
) returning_buyers
UNION ALL SELECT 'Авторы с продажами',count(DISTINCT seller_id) FROM sold
UNION ALL SELECT 'Полученные заявки авторов',count(*) FROM author_applications
 WHERE user_id<>$1 AND submitted_at>=(SELECT start_at FROM period)
UNION ALL SELECT 'Сейчас в каталоге · авторы',count(DISTINCT seller_id) FROM catalog
UNION ALL SELECT 'Сейчас в каталоге · модули',count(*) FROM catalog
