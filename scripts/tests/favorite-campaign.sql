-- Isolated PostgreSQL fixture only. Never run against live orders.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE seller uuid; buyer uuid; m uuid; c uuid; v uuid; o uuid;
BEGIN
 SELECT id,seller_id INTO STRICT m,seller FROM modules WHERE status='published' AND NOT is_demo LIMIT 1;
 INSERT INTO users(username,display_name,ref_code) VALUES ('campaign_test','Test','zzcamp01') RETURNING id INTO buyer;
 INSERT INTO favorite_campaign(module_id,seller_id,name) VALUES(m,seller,'Campaign QA') RETURNING id INTO c;
 INSERT INTO promotion_visitors(token_hash,policy_version,expires_at,utm_source,utm_campaign)
 VALUES(sha256(uuid_send(gen_random_uuid())),'analytics-1',now()+interval '1 day','miro_author',c::text) RETURNING id INTO v;
 UPDATE promotion_visitors SET utm_campaign=c::text WHERE id=v;
 IF (SELECT count(*) FROM favorite_visit WHERE visitor_id=v)<>1 THEN RAISE EXCEPTION 'visit deduplication'; END IF;
 INSERT INTO orders(buyer_id,provider,total_kopecks,status,paid_at) VALUES(buyer,'cloudpayments',1000,'paid',now()) RETURNING id INTO o;
 INSERT INTO order_items(order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks)
 VALUES(o,m,seller,1000,1000,200,800);
 INSERT INTO promotion_orders(order_id,visitor_id) VALUES(o,v);
 IF NOT EXISTS(SELECT FROM promotion_order_attribution WHERE order_id=o AND utm_campaign=c::text) THEN RAISE EXCEPTION 'attribution'; END IF;
END $$;
\set history_sql `cat crates/app/src/routes/favorite_history.sql`
CREATE FUNCTION pg_temp.history(uuid) RETURNS SETOF jsonb LANGUAGE SQL AS :'history_sql';
CREATE TEMP VIEW campaign_qa AS SELECT pg_temp.history(NULL) AS jsonb_build_array;
DO $$
BEGIN
 IF NOT EXISTS(SELECT FROM campaign_qa WHERE jsonb_build_array->3 @> '[["Campaign QA",1,1,1000]]') THEN RAISE EXCEPTION 'gross'; END IF;
 UPDATE promotion_visitors SET revoked_at=now() WHERE utm_campaign IN (SELECT id::text FROM favorite_campaign WHERE name='Campaign QA');
 IF EXISTS(SELECT FROM favorite_visit v JOIN favorite_campaign c ON c.id=v.campaign_id WHERE c.name='Campaign QA')
 OR NOT EXISTS(SELECT FROM campaign_qa WHERE jsonb_build_array->3 @> '[["Campaign QA",0,0,0]]') THEN RAISE EXCEPTION 'revocation'; END IF;
END $$;
ROLLBACK;
