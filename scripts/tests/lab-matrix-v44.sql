-- Disposable migrated database only, executed by the test database owner.
BEGIN;
CREATE ROLE lab_worker NOLOGIN;
\ir ../../lab/systemd/production.sql
INSERT INTO release_candidates(module_id,seller_id,version,previous_version,revision,request_hash,manifest,state)
SELECT id,seller_id,'qa-test','',edit_revision,sha256('qa'::bytea),'{}','review' FROM modules LIMIT 1 RETURNING id AS cid \gset
INSERT INTO release_inputs(candidate_id,variant,filename,sha) VALUES (:'cid','oc4','qa.zip',repeat('0',64));
SET LOCAL ROLE lab_worker;
INSERT INTO lab_screens(candidate_id,name,png) VALUES (:'cid','qa','x');
INSERT INTO lab_results(candidate_id,variant,cms_version,php_version,theme,scenario,image_sha,runner_sha,details,lab_profile,evidence_tier,network_isolation)
VALUES (:'cid','oc4','4.0','8.3','default','clean','i','r','{"passed":true,"network_isolation":"loopback_only"}','generic_ocmod','generic_smoke','unverified');
SELECT 1 / (NOT lab_matrix_ok(:'cid'))::int;
RESET ROLE;
UPDATE lab_results SET network_isolation='loopback_only' WHERE candidate_id=:'cid';
UPDATE release_candidates SET previous_version='v1' WHERE id=:'cid';
SELECT 1 / (NOT lab_matrix_ok(:'cid'))::int;
UPDATE release_candidates SET previous_version='' WHERE id=:'cid';
SET LOCAL ROLE lab_worker;
SELECT 1 / lab_matrix_ok(:'cid')::int;
UPDATE release_candidates SET state='approved',approved_at=now() WHERE id=:'cid';
ROLLBACK;
