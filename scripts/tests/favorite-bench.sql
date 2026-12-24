-- Isolated migrated fixture only. Invoke psql from the repository root.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL statement_timeout='30s';
INSERT INTO users(username,display_name,ref_code)
 SELECT 'fixture_user_'||i,'Bench','zz'||lpad(i::text,6,'0') FROM generate_series(1,5000) i;
INSERT INTO modules(seller_id,category_id,slug,title,short_summary,status,price_kopecks)
 SELECT seller_id,category_id,'bench-'||i,'Bench','Fixture','published',100
 FROM (SELECT seller_id,category_id FROM modules LIMIT 1) m CROSS JOIN generate_series(1,10000) i;
INSERT INTO customer_favorites(user_id,module_id,price,version)
 SELECT u.id,m.id,100,'1' FROM users u CROSS JOIN generate_series(0,19) j JOIN modules m ON true
 WHERE username LIKE 'fixture_user_%' AND m.slug='bench-'||(1+((substring(u.username from '^fixture_user_([0-9]+)$')::integer*17+j)%10000));
UPDATE customer_favorites SET watches=ARRAY['version'],watch_id=gen_random_uuid(),seen='{"version":"old"}' WHERE user_id IN (SELECT id FROM users WHERE username LIKE 'fixture_user_%' LIMIT 50);
ANALYZE customer_favorites;
ANALYZE modules;
SELECT id AS who FROM users WHERE username='fixture_user_1' \gset
SELECT count(*) FROM customer_favorites;
PREPARE fav_list(uuid,text[]) AS
\i crates/app/src/routes/favorite_list.sql
EXPLAIN (ANALYZE,BUFFERS) EXECUTE fav_list(:'who','{}');
EXPLAIN (ANALYZE,BUFFERS) SELECT slug FROM customer_favorites f JOIN modules m ON m.id=f.module_id WHERE f.user_id=:'who' ORDER BY saved_at DESC;
EXPLAIN (ANALYZE,BUFFERS)
\i crates/app/src/routes/favorite_watch.sql
EXPLAIN (ANALYZE,BUFFERS)
\i crates/app/src/routes/favorite_graph.sql
ROLLBACK;
