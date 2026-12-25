-- Run only against a disposable migrated fixture containing strizh and strizh-lite.
-- psql -X -v ON_ERROR_STOP=1 "$QA_DATABASE_URL" -f scripts/tests/release-policy.sql
BEGIN;
DO $$
DECLARE
 owner_id uuid := '019af100-0000-7000-8000-000000000001';
 seller uuid;
 item uuid;
 sibling uuid;
 author_rule uuid;
 local_rule uuid;
 obs uuid;
 review uuid;
BEGIN
 SELECT id,seller_id INTO STRICT item,seller FROM modules WHERE slug='strizh';
 SELECT id INTO STRICT sibling FROM modules WHERE slug='strizh-lite';
 IF EXISTS (SELECT FROM release_rules WHERE seller_id=seller) THEN
   RAISE EXCEPTION 'expected disposable seed without rules';
 END IF;
 UPDATE modules SET seller_id=seller WHERE id=sibling;
 INSERT INTO release_rules(seller_id,automatic,paused,allow_reviewed,reason,actor,expires_at,lab_mode)
 VALUES(seller,true,false,true,'fixture only',owner_id,now()+interval '7 days','auto') RETURNING id INTO author_rule;
 INSERT INTO release_observations(module_id,seller_id,version,fingerprint,files)
 VALUES(item,seller,'1.2.3',repeat('a',64),'fixture.php') RETURNING id INTO obs;
 INSERT INTO release_reviews(observation,actor,reason) VALUES(obs,owner_id,'fixture review') RETURNING id INTO review;
 IF NOT EXISTS(SELECT FROM allowed_release_reviews WHERE review_id=review AND module_id=item)
    OR EXISTS(SELECT FROM allowed_release_reviews WHERE review_id=review AND module_id=sibling)
 THEN RAISE EXCEPTION 'review escaped its module'; END IF;
 INSERT INTO release_rules(seller_id,module_id,automatic,paused,allow_reviewed,reason,actor,expires_at,lab_mode)
 VALUES(seller,item,false,true,false,'local pause',owner_id,now()+interval '7 days','pause') RETURNING id INTO local_rule;
 IF NOT EXISTS(SELECT FROM effective_release_rule WHERE module_id=item AND paused AND NOT automatic)
   OR NOT EXISTS(SELECT FROM effective_release_rule WHERE module_id=sibling AND automatic AND NOT paused)
   OR EXISTS(SELECT FROM allowed_release_reviews WHERE review_id=review)
 THEN RAISE EXCEPTION 'module precedence failed'; END IF;
 UPDATE release_rules SET revoked_at=now(),revoked_by=owner_id WHERE id=local_rule;
 IF NOT EXISTS(SELECT FROM allowed_release_reviews WHERE review_id=review AND rule_id=author_rule)
 THEN RAISE EXCEPTION 'author fallback failed'; END IF;
 UPDATE release_reviews SET revoked_at=now() WHERE id=review;
 IF EXISTS(SELECT FROM allowed_release_reviews WHERE review_id=review)
 THEN RAISE EXCEPTION 'review revocation failed'; END IF;
 UPDATE release_rules SET created_at=now()-interval '10 days',expires_at=now()-interval '1 day' WHERE id=author_rule;
 IF EXISTS(SELECT FROM effective_release_rule WHERE id=author_rule)
 THEN RAISE EXCEPTION 'expired rule still active'; END IF;
END $$;
ROLLBACK;
