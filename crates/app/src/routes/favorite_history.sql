WITH scope AS MATERIALIZED (
 SELECT id,title FROM modules WHERE ($1::uuid IS NULL OR seller_id=$1) AND status='published' AND NOT is_demo
), recent AS (
 SELECT module_id,jsonb_agg(jsonb_build_array(day,added,removed) ORDER BY day DESC) AS series
 FROM favorite_daily WHERE day>=(now() AT TIME ZONE 'Europe/Moscow')::date-29 GROUP BY module_id
), campaigns AS MATERIALIZED (
 SELECT c.* FROM favorite_campaign c JOIN scope s ON s.id=c.module_id WHERE ($1 IS NULL OR c.seller_id=$1)
), visits AS (
 SELECT campaign_id,count(*) n FROM favorite_visit v JOIN promotion_visitors p ON p.id=v.visitor_id
 WHERE v.visited_at>=now()-interval '30 days' AND p.revoked_at IS NULL AND p.expires_at>now() GROUP BY campaign_id
), sales AS (
 SELECT c.id,count(DISTINCT o.id) n,sum(i.line_total_kopecks) gross
 FROM campaigns c JOIN promotion_order_attribution a ON a.utm_source='miro_author' AND a.utm_campaign=c.id::text
 JOIN favorite_visit v ON v.visitor_id=a.visitor_id AND v.campaign_id=c.id
 JOIN orders o ON o.id=a.order_id AND o.created_at>=v.visited_at AND o.paid_at>=now()-interval '30 days'
 JOIN order_items i ON i.order_id=o.id AND i.module_id=c.module_id AND i.seller_id=c.seller_id
 WHERE o.status IN ('paid','refunded') AND o.total_kopecks>0 GROUP BY c.id
), results AS (
 SELECT c.module_id,jsonb_agg(jsonb_build_array(c.name,coalesce(v.n,0),coalesce(s.n,0),coalesce(s.gross,0)) ORDER BY c.created_at DESC) campaigns
 FROM campaigns c LEFT JOIN visits v ON v.campaign_id=c.id LEFT JOIN sales s ON s.id=c.id GROUP BY c.module_id
)
SELECT jsonb_build_array(m.id,m.title,coalesce(r.series,'[]'),coalesce(a.campaigns,'[]'))
FROM scope m LEFT JOIN recent r ON r.module_id=m.id LEFT JOIN results a ON a.module_id=m.id
WHERE r.series IS NOT NULL OR a.campaigns IS NOT NULL ORDER BY m.title LIMIT 500
