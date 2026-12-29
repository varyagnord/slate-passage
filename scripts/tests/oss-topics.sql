-- PostgreSQL 19. Run on a disposable migrated fixture only.
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
 IF NOT EXISTS (SELECT FROM oss_topic_policy WHERE config#>>'{rules,0,mode}'='strict' AND jsonb_array_length(config->'rules')=10)
 OR EXISTS(SELECT FROM oss_topic_checks) THEN RAISE EXCEPTION 'expected fresh migration'; END IF;
END $$;
INSERT INTO oss_topic_checks(url,version,fingerprint,verdict,rule,reason,evidence,topic,retry_at)
 SELECT 'https://github.com/fixture/repo-'||n,1,'r1',CASE WHEN n%1000=0 THEN 'wait' WHEN n%5=0 THEN 'deny' ELSE 'pass' END,'Тема','Метка','Test','payment',now()-interval '10 minutes' FROM generate_series(1,100000) n;
ANALYZE oss_topic_checks;
EXPLAIN (ANALYZE,BUFFERS) SELECT verdict,rule FROM oss_topic_checks WHERE url='https://github.com/fixture/repo-55' AND version=1 AND fingerprint='r1';
EXPLAIN (ANALYZE,BUFFERS) SELECT url FROM oss_topic_checks WHERE verdict='wait' AND version=1 AND retry_at<=now() ORDER BY retry_at LIMIT 4 FOR UPDATE SKIP LOCKED;
EXPLAIN (ANALYZE,BUFFERS) SELECT url FROM oss_topic_checks WHERE verdict<>'pass' AND version=1 ORDER BY checked_at DESC,url LIMIT 26;
DO $$
DECLARE n integer;
BEGIN
 WITH batch AS (SELECT url FROM oss_topic_checks WHERE version=1 AND verdict='wait' AND retry_at<=now() ORDER BY retry_at LIMIT 4 FOR UPDATE SKIP LOCKED)
 UPDATE oss_topic_checks c SET retry_at=now()+make_interval(mins=>30) FROM batch b WHERE c.url=b.url;
 GET DIAGNOSTICS n=ROW_COUNT;
 IF n<>4 THEN RAISE EXCEPTION 'batch overflow'; END IF;
 UPDATE oss_topic_policy SET version=2 WHERE version=1;
 UPDATE oss_topic_policy SET version=3 WHERE version=1;
 IF FOUND THEN RAISE EXCEPTION 'stale save'; END IF;
 UPDATE oss_topic_checks SET verdict='pass' WHERE version=2 AND fingerprint='r1';
 IF FOUND THEN RAISE EXCEPTION 'stale result'; END IF;
END $$;
ROLLBACK;
