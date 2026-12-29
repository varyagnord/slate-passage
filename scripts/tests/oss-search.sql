-- Disposable migrated fixture. Check cursor bounds, rollover and invalidation.
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
 INSERT INTO oss_search_progress(phrase,next_page,policy_version) VALUES('fixture shipping',2,1);
 ASSERT (SELECT next_page FROM oss_search_progress WHERE phrase='fixture shipping' AND policy_version=1 AND searched_at>now()-interval '1 day')=2;
 ASSERT NOT EXISTS(SELECT FROM oss_search_progress WHERE phrase='fixture shipping' AND policy_version=2);
 UPDATE oss_search_progress SET searched_at=now()-interval '25 hours' WHERE phrase='fixture shipping';
 ASSERT NOT EXISTS(SELECT FROM oss_search_progress WHERE phrase='fixture shipping' AND searched_at>now()-interval '1 day');
 BEGIN
  UPDATE oss_search_progress SET next_page=11 WHERE phrase='fixture shipping';
  RAISE EXCEPTION 'out-of-range page';
 EXCEPTION WHEN check_violation THEN NULL;
 END;
END $$;
ROLLBACK;
