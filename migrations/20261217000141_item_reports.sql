CREATE OR REPLACE VIEW payout_reportable_sales AS
 SELECT v.*,coalesce(ref.gross_refund,0) AS gross_refund, v.platform_fee_kopecks-coalesce(ref.gross_refund,0)
      +(v.seller_net_kopecks-v.remaining) AS fee_after_refund
 FROM payout_sale_balances v LEFT JOIN LATERAL
 (SELECT CASE WHEN EXISTS (SELECT FROM order_items sibling
                              WHERE sibling.order_id=v.order_id AND sibling.id<>v.item_id)
              THEN CASE WHEN line.refunded_by IS NULL THEN 0::bigint ELSE line.line_total_kopecks END
              ELSE (SELECT sum(r.amount_kopecks)::bigint FROM marketplace_refund_operations r
                    WHERE r.order_id=v.order_id) END AS gross_refund
    FROM order_items line WHERE line.id=v.item_id) ref ON true
 WHERE v.sale_legal_model='agent' AND v.check_state='matched'
 AND coalesce(ref.gross_refund,0) BETWEEN v.seller_net_kopecks-v.remaining AND v.line_total_kopecks
 AND v.remaining>=0;
