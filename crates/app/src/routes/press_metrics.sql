WITH google AS (
 SELECT r->'keys'->>0 url,r->>'impressions' impressions,r->>'clicks' clicks FROM promotion_snapshots
 CROSS JOIN LATERAL jsonb_array_elements(coalesce(nullif(data->'rows','null'),'[]')) r
 WHERE report='web_overall_page' AND provider='google' AND resource=$1||'/'
), counts AS (
 SELECT subject,sum(hits) FILTER(WHERE kind='view') views,sum(hits) FILTER(WHERE kind='module') clicks
 FROM editorial_daily WHERE day>=(now() AT TIME ZONE 'Europe/Moscow')::date-29 GROUP BY subject
), sold AS (
 SELECT DISTINCT ON(i.id) i.id,v.post_id,i.order_id,i.line_total_kopecks FROM press_visits v
 JOIN promotion_visitors u ON u.id=v.visitor_id AND u.revoked_at IS NULL AND u.policy_version='analytics-1' AND u.expires_at>now()
 JOIN promotion_orders o ON o.visitor_id=v.visitor_id AND o.created_at BETWEEN v.clicked_at AND v.clicked_at+interval '7 days'
 JOIN orders paid ON paid.id=o.order_id AND paid.paid_at>=(date_trunc('day',now(),'Europe/Moscow')-interval '29 days') AND paid.status='paid'
 JOIN order_items i ON i.order_id=paid.id AND i.module_id=v.module_id AND i.refunded_by IS NULL
 ORDER BY i.id,v.clicked_at DESC,v.post_id
), sales AS (SELECT post_id,count(DISTINCT order_id)||' / '||round(sum(line_total_kopecks)/100.0,2)||' ₽' value FROM sold GROUP BY post_id)
SELECT a.id::text,a.title,coalesce(s.data#>>'{inspectionResult,indexStatusResult,coverageState}','Нет проверки'),
 coalesce(g.impressions,'—'),coalesce(g.clicks,'—'),coalesce(c.views,0)::bigint,coalesce(c.clicks,0)::bigint,coalesce(sales.value,'—')
FROM editorial_sources a LEFT JOIN counts c ON c.subject=a.slug
LEFT JOIN promotion_snapshots s ON s.provider='google' AND s.report='inspection' AND s.resource=$1||'/blog/'||a.slug
LEFT JOIN google g ON g.url=$1||'/blog/'||a.slug LEFT JOIN sales ON sales.post_id=a.id
ORDER BY c.clicks DESC NULLS LAST,a.id DESC LIMIT 100
