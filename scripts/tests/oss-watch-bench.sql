-- Disposable DB only. Exercises the 8-event history with a highly active repository.
\set ON_ERROR_STOP on
BEGIN;
CREATE TEMP TABLE events AS
 SELECT n AS id,CASE WHEN n%2=0 THEN 1 ELSE 2+n%999 END AS module_id, 'Проверено'::text AS note
 FROM generate_series(1,100000) AS n;
ANALYZE events;
PREPARE recent(int) AS SELECT note FROM events WHERE module_id=$1 ORDER BY id DESC LIMIT 8;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(1);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(367);
CREATE INDEX events_mid ON events(module_id);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(1);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(367);
DROP INDEX events_mid;
CREATE INDEX events_recent ON events(module_id,id DESC);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(1);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) EXECUTE recent(367);
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) SELECT e.* FROM generate_series(1,40) m
 CROSS JOIN LATERAL (SELECT note FROM events WHERE module_id=m ORDER BY id DESC LIMIT 8)e;
EXPLAIN (ANALYZE,BUFFERS,VERBOSE) SELECT note FROM (
 SELECT note,row_number() OVER (PARTITION BY module_id ORDER BY id DESC) AS position
 FROM events WHERE module_id BETWEEN 1 AND 40)s WHERE position<=8;
DEALLOCATE recent;
ROLLBACK;
