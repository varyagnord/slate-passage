-- Only on the disposable benchmark database, psql from the repository root.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL statement_timeout = '30s';
\i crates/app/src/routes/favorite_graph.sql
CREATE TEMP TABLE expected ON COMMIT DROP AS SELECT *, xmin AS version FROM favorite_pairs;
DO $$ BEGIN ASSERT (SELECT count(*) FROM expected)>6; END $$;
\i crates/app/src/routes/favorite_graph.sql
DO $$ BEGIN
    ASSERT NOT EXISTS ((SELECT *, xmin FROM favorite_pairs) EXCEPT ALL TABLE expected);
    ASSERT NOT EXISTS (TABLE expected EXCEPT ALL (SELECT *, xmin FROM favorite_pairs));
END $$;
DELETE FROM favorite_pairs WHERE lhs = (SELECT lhs FROM expected LIMIT 1);
UPDATE favorite_pairs SET support=support+1 WHERE lhs=(SELECT lhs FROM favorite_pairs LIMIT 1);
INSERT INTO favorite_pairs SELECT a.lhs,b.lhs,7 FROM expected a CROSS JOIN expected b
 WHERE a.lhs<>b.lhs AND NOT EXISTS (SELECT FROM expected WHERE lhs=a.lhs AND rhs=b.lhs) LIMIT 1;
\i crates/app/src/routes/favorite_graph.sql
DO $$ BEGIN
    ASSERT NOT EXISTS (TABLE favorite_pairs EXCEPT ALL SELECT lhs,rhs,support FROM expected);
    ASSERT NOT EXISTS (SELECT lhs,rhs,support FROM expected EXCEPT ALL TABLE favorite_pairs);
END $$;
PREPARE ack(jsonb) AS
\i crates/app/src/routes/favorite_ack.sql
CREATE TEMP TABLE samples AS SELECT user_id,module_id,watch_id,watches,seen AS previous,
 '{"version":"ack"}'::jsonb AS snapshot FROM customer_favorites WHERE watches<>'{}' ORDER BY user_id,module_id LIMIT 100;
SELECT jsonb_agg(s) AS changes FROM samples s \gset
UPDATE customer_favorites SET watch_id=gen_random_uuid()
 WHERE (user_id,module_id)=(SELECT user_id,module_id FROM samples LIMIT 1);
EXECUTE ack(:'changes');
EXECUTE ack(:'changes');
DO $$ BEGIN
    ASSERT (SELECT count(*) FROM samples s JOIN customer_favorites f USING(user_id,module_id)
            WHERE f.seen=s.snapshot) = 99;
END $$;
ROLLBACK;
