-- Only for disposable PostgreSQL 19 with seeded data. Never modify production rules.
BEGIN;
DO $$
DECLARE
 actor_id uuid:='019af100-0000-7000-8000-000000000001';
 mid uuid; seller uuid; candidate uuid;
BEGIN
 SELECT id,seller_id INTO STRICT mid,seller FROM modules WHERE slug='strizh-lite';
 ASSERT release_lab_mode(mid)='advisory';
 INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest)
 SELECT id,seller_id,'qa-only',current_version,edit_revision,sha256('qa-only'::bytea),'{}' FROM modules WHERE id=mid
 RETURNING id INTO candidate;
 ASSERT EXISTS(SELECT FROM publishable_release_candidates WHERE id=candidate);
 ASSERT NOT EXISTS(SELECT FROM cleared_release_candidates WHERE id=candidate);
 UPDATE release_candidates SET required_reviews=ARRAY[repeat('a',64)] WHERE id=candidate;
 ASSERT NOT EXISTS(SELECT FROM publishable_release_candidates WHERE id=candidate);
 UPDATE release_candidates SET required_reviews='{}' WHERE id=candidate;
 INSERT INTO lab_default_history(mode,actor,reason) VALUES('review',actor_id,'test global');
 ASSERT release_lab_mode(mid)='review';
 ASSERT NOT EXISTS(SELECT FROM publishable_release_candidates WHERE id=candidate);
 PERFORM set_config('miro.candidate',candidate::text,true);
 BEGIN
  UPDATE release_candidates SET state='published' WHERE id=candidate;
  RAISE EXCEPTION 'missing enforcement';
 EXCEPTION WHEN raise_exception THEN
  IF SQLERRM<>'approval required' THEN RAISE; END IF;
 END;
 INSERT INTO release_rules(seller_id,module_id,automatic,paused,allow_reviewed,lab_mode,actor,reason,expires_at)
 VALUES(seller,mid,false,false,false,'advisory',actor_id,'test override',now()+interval '1 day');
 ASSERT release_lab_mode(mid)='advisory';
 UPDATE release_candidates SET state='running',attempts=1,claim=uuidv7() WHERE id=candidate;
 UPDATE release_candidates SET state='published' WHERE id=candidate;
 ASSERT (SELECT background='running' AND claim IS NOT NULL FROM release_candidates WHERE id=candidate);
 UPDATE release_candidates SET background='failed',claim=NULL WHERE id=candidate;
 ASSERT (SELECT state='published' FROM release_candidates WHERE id=candidate);
 ASSERT NOT lab_matrix_ok(candidate);
 UPDATE release_candidates SET state='reverted' WHERE id=candidate;
 ASSERT (SELECT background IS NULL FROM release_candidates WHERE id=candidate);
END $$;
ROLLBACK;
