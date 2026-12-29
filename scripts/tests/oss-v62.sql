-- Only on the disposable seeded database via release-gate-v62.py --sql.
SELECT id AS mid,slug,seller_id AS sid FROM modules WHERE status='published' LIMIT 1 \gset
SELECT id AS claimant FROM users WHERE id<>:'sid' AND seller_status='approved' LIMIT 1 \gset
UPDATE users SET email_verified_at=now() WHERE id=:'claimant';
INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest,state)
SELECT id,seller_id,'qa-test','',edit_revision,sha256('qa'::bytea),'{}','review' FROM modules WHERE id=:'mid' RETURNING id AS cid \gset
UPDATE modules SET is_free=true,price_kopecks=0 WHERE id=:'mid';
EXECUTE proof(:'slug',:'sid','https://github.com/test/repo');
SELECT 1 / (:ROW_COUNT=0)::int;
INSERT INTO module_oss_origins(module_id,spdx_license,upstream_provider,upstream_repo_url,upstream_author,upstream_commit_sha,license_file_present,tested_candidate,curator)
VALUES (:'mid','MIT','github','https://github.com/test/repo','test',repeat('1',40),true,:'cid',:'sid');
UPDATE modules SET origin_kind='curated_oss',price_kopecks=40000,is_free=false,is_featured=true WHERE id=:'mid';
SELECT 1/(price_kopecks=0 AND is_free AND NOT is_featured)::int FROM modules WHERE id=:'mid';
EXECUTE claim(:'slug','claim_ownership','qa@example.org','first',:'claimant') \gset
EXECUTE claim(:'slug','claim_ownership','qa@example.org','second',:'claimant') \gset
SELECT 1/(:'verify_token'='first')::int;
EXECUTE decide(:'id','approved_transferred',:'sid','first','claim_ownership');
SELECT 1/(:ROW_COUNT=1)::int;
EXECUTE decide(:'id','approved_transferred',:'sid','first','claim_ownership');
SELECT 1/(:ROW_COUNT=0)::int;
EXECUTE transfer(:'mid',:'claimant',true,'https://github.com/test/repo');
SELECT 1/(:ROW_COUNT=0)::int;
UPDATE release_candidates SET state='failed' WHERE id=:'cid';
EXECUTE transfer(:'mid',:'claimant',true,'https://github.com/test/other');
SELECT 1/(:ROW_COUNT=0)::int;
SAVEPOINT before_transfer;
EXECUTE transfer(:'mid',:'claimant',true,'https://github.com/test/repo');
SELECT 1/(:ROW_COUNT=1)::int;
SELECT 1/(seller_id=:'claimant' AND status='pending_review' AND origin_kind='author')::int FROM modules WHERE id=:'mid';
ROLLBACK TO before_transfer;
EXECUTE transfer(:'mid',:'claimant',false,'https://github.com/test/repo');
SELECT 1/(:ROW_COUNT=1)::int;
SELECT 1/(seller_id=:'sid' AND status='archived')::int FROM modules WHERE id=:'mid';
-- A paused schedule must still allow explicit owner requests, including the final INSERT.
UPDATE oss_autopilot_settings SET enabled=false WHERE id=1;
SELECT version AS policy_version FROM oss_topic_policy \gset
EXECUTE draft('https://github.com/demo/manual','demo',repeat('1',40),'MIT',false,'test','test',40,'cache','internal',false, :policy_version-1);
SELECT 1/(:ROW_COUNT=0)::int;
EXECUTE draft('https://github.com/demo/manual','demo',repeat('1',40),'MIT',false,'test','test',40,'cache','internal',true, :policy_version);
SELECT 1/(:ROW_COUNT=0)::int;
EXECUTE draft('https://github.com/demo/manual','demo',repeat('1',40),'MIT',false,'test','test',40,'cache','internal',false, :policy_version);
SELECT 1/(:ROW_COUNT=1)::int;
EXECUTE draft('https://github.com/demo/manual','demo',repeat('1',40),'MIT',false,'test','test',40,'cache','internal',false, :policy_version);
SELECT 1/(:ROW_COUNT=0)::int;

-- Manual proposals survive a disabled schedule and do not consume its quota.
DO $$ BEGIN
 ASSERT EXISTS (SELECT FROM oss_autopilot_drafts WHERE upstream_repo_url='https://github.com/demo/manual' AND NOT scheduled);
END $$;
INSERT INTO oss_autopilot_runs(outcome,scheduled) VALUES('skipped_all_covered',false);
INSERT INTO oss_review_notes(url,title,license,topic,summary,reason,revision)
VALUES ('https://github.com/demo/automatic','demo/automatic','MIT','checkout','Example','Нет установщика','1');
INSERT INTO oss_repo_blocklist(upstream_repo_url,reason) VALUES ('https://github.com/demo/Blocked','Уже есть аналог');
EXECUTE draft('https://github.com/demo/blocked','demo',repeat('1',40),'MIT',false,'test','test',40,'cache','internal',false, :policy_version);
SELECT 1/(:ROW_COUNT=0)::int;
