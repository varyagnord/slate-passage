-- Only for disposable PostgreSQL after migration 234. Rolls back all writes.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
  mid uuid;
  seller uuid;
  base_id uuid;
  test_id uuid;
  request_id uuid;
  repo text := 'https://github.com/example/oss-watch-'||uuidv7()::text;
BEGIN
  SELECT m.id,m.seller_id INTO STRICT mid,seller FROM modules m JOIN users u ON u.id=m.seller_id
   WHERE m.status='published' AND m.origin_kind='author' AND u.is_seller AND u.seller_status='approved'
   AND u.seller_trust_tier='standard' AND NOT EXISTS(SELECT FROM module_oss_origins WHERE module_id=m.id)
   LIMIT 1;
  UPDATE modules SET origin_kind='curated_oss',price_kopecks=0,is_free=true WHERE id=mid;
  INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest,lab_profile,evidence_tier,priority,state)
   VALUES(mid,seller,'oss-previous','',1,sha256('old'),'{}','generic_ocmod','generic_smoke',0,'published') RETURNING id INTO base_id;
  INSERT INTO module_oss_origins(module_id,curator,tested_candidate,upstream_provider,upstream_repo_url,upstream_author,upstream_commit_sha,spdx_license,license_file_present)
   VALUES(mid,seller,base_id,'github',repo,'Fixture',repeat('a',40),'MIT',true);
  ASSERT EXISTS(SELECT FROM oss_active_watch WHERE module_id=mid AND NOT trusted AND NOT consent);
  ASSERT settings_message(mid) NOT LIKE '%{url}%';
  INSERT INTO oss_repo_blocklist(upstream_repo_url) VALUES(repo);
  ASSERT NOT EXISTS(SELECT FROM oss_active_watch WHERE module_id=mid);
  DELETE FROM oss_repo_blocklist WHERE upstream_repo_url=repo;
  INSERT INTO oss_follow VALUES(mid,seller,'1.0');
  INSERT INTO oss_follow VALUES(mid,seller,'1.0') ON CONFLICT DO NOTHING;
  ASSERT (SELECT count(*) FROM oss_follow WHERE module_id=mid)=1;
  INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest,lab_profile,evidence_tier,priority,state)
   VALUES(mid,seller,'oss-test','oss-previous',1,sha256('new'),'{}','generic_ocmod','generic_smoke',0,'queued') RETURNING id INTO test_id;
  INSERT INTO oss_changes(module_id,source,base,version,commit_sha,digest,report,candidate,state)
   VALUES(mid,repo,repeat('a',40),'oss-test',repeat('b',40),'hash','{}',test_id,'lab');
  ASSERT NOT EXISTS(SELECT FROM oss_ready_updates WHERE module_id=mid);
  UPDATE oss_watches SET provider_id='423',snapshot=jsonb_build_object('tag','v1.0.2','sha',repeat('b',40)),next_at=now()+interval '24 hours' WHERE module_id=mid;
  UPDATE oss_changes SET version='1.0.2',report=jsonb_build_object('archive_sha',repeat('e',64)) WHERE candidate=test_id;
  INSERT INTO release_inputs(candidate_id,variant,filename,sha) VALUES(test_id,'legacy','module.ocmod.zip',repeat('e',64));
  UPDATE release_candidates c SET state='running',version='1.0.2',revision=m.edit_revision,previous_version=m.current_version FROM modules m WHERE c.id=test_id AND m.id=mid;
  UPDATE release_candidates SET state='failed',report='{"runs":[{"cms":"3.0.3.8","php":"8.2","network_isolation":"loopback_only","passed":false,"phase":"install","scenario":"clean"}]}' WHERE id=test_id;
  ASSERT EXISTS(SELECT FROM oss_first_evidence WHERE module_id=mid AND evidence->>'attempt'='1');
  UPDATE release_candidates SET state='running' WHERE id=test_id;
  ASSERT NOT EXISTS(SELECT FROM oss_first_evidence WHERE module_id=mid);
  UPDATE release_candidates SET state='failed' WHERE id=test_id;
  ASSERT EXISTS(SELECT FROM oss_first_evidence WHERE module_id=mid AND evidence->>'attempt'='2');
  UPDATE oss_watches SET refused=true WHERE module_id=mid;
  ASSERT NOT EXISTS(SELECT FROM oss_first_evidence WHERE module_id=mid);
  UPDATE oss_watches SET refused=false WHERE module_id=mid;
  UPDATE release_candidates SET report=jsonb_set(report,'{runs,0,phase}','"network_check"') WHERE id=test_id;
  ASSERT NOT EXISTS(SELECT FROM oss_first_evidence WHERE module_id=mid);
  UPDATE release_candidates SET state='queued' WHERE id=test_id;
  INSERT INTO oss_claim_requests(module_id,claim_kind,requester_handle,contact_email,verify_token,requester_id)
   VALUES(mid,'claim_ownership','fixture','fixture@example.org',uuidv7()::text,seller) RETURNING id INTO request_id;
  ASSERT NOT EXISTS(SELECT FROM oss_active_watch WHERE module_id=mid);
  ASSERT (SELECT state FROM release_candidates WHERE id=test_id)='queued';
  UPDATE oss_claim_requests SET status='approved_transferred' WHERE id=request_id;
  ASSERT (SELECT state FROM release_candidates WHERE id=test_id)='reverted';
  ASSERT (SELECT state FROM release_candidates WHERE id=base_id)='published';
  UPDATE modules SET origin_kind='author' WHERE id=mid;
  ASSERT NOT EXISTS(SELECT FROM oss_follow WHERE module_id=mid);
  ASSERT NOT EXISTS(SELECT FROM oss_active_watch WHERE module_id=mid);
END $$;
ROLLBACK;
