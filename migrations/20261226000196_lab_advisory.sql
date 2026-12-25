-- Existing explicit rules retain their semantics. Absence of a rule means advisory.
ALTER TABLE release_rules ADD COLUMN lab_mode text;
UPDATE release_rules SET lab_mode=CASE WHEN paused THEN 'pause' WHEN automatic THEN 'auto' ELSE 'review' END;
ALTER TABLE release_rules ALTER COLUMN lab_mode SET DEFAULT 'advisory',
 ALTER COLUMN lab_mode SET NOT NULL,
 ADD CONSTRAINT lab_modes CHECK (lab_mode IN ('advisory','off','auto','review','pause')
 AND paused=(lab_mode='pause') AND automatic=(lab_mode='auto'));
CREATE OR REPLACE VIEW effective_release_rule AS
 SELECT m.id AS module_id,m.seller_id,r.id,r.automatic,r.paused,r.allow_reviewed,r.expires_at,r.lab_mode
 FROM modules m JOIN LATERAL (
 SELECT * FROM release_rules s WHERE s.seller_id=m.seller_id AND (s.module_id=m.id OR s.module_id IS NULL)
 AND s.revoked_at IS NULL AND s.expires_at>now() ORDER BY s.module_id NULLS LAST LIMIT 1
 ) r ON true;
CREATE FUNCTION release_lab_mode(mid uuid) RETURNS text LANGUAGE sql STABLE AS $$
 SELECT coalesce((SELECT lab_mode FROM effective_release_rule WHERE module_id=mid),'advisory')
$$;
ALTER TABLE release_candidates ADD COLUMN background text
 CHECK (background IS NULL OR (background IN ('queued','running','failed','passed','off') AND state='published'));
CREATE INDEX lab_background_queue ON release_candidates(created_at) WHERE background IN ('queued','running');
CREATE TABLE lab_heartbeat (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 seen_at timestamptz NOT NULL DEFAULT now(),host text NOT NULL CHECK(host IN ('red','blue'))
);
-- No relaxation of scanner checks or expiry of individual approved fingerprints.
CREATE VIEW publishable_release_candidates AS
 SELECT c.id FROM release_candidates c JOIN modules m ON m.id=c.module_id
 WHERE m.seller_id=c.seller_id AND c.revision=m.edit_revision
 AND c.state NOT IN ('published','reverted')
 AND (c.id IN (SELECT id FROM cleared_release_candidates) OR
 (release_lab_mode(m.id) IN ('advisory','off') AND NOT EXISTS (
   SELECT FROM unnest(c.required_reviews) AS pin(fingerprint)
   WHERE NOT EXISTS (SELECT FROM allowed_release_reviews a WHERE a.module_id=c.module_id
      AND a.seller_id=c.seller_id AND a.fingerprint=pin.fingerprint)
 )));
CREATE OR REPLACE FUNCTION require_lab_candidate() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM modules m WHERE m.id=NEW.module_id AND m.slug IN ('strizh','strizh-lite') AND m.status='published')
 AND NOT EXISTS(SELECT FROM release_candidates c JOIN release_inputs i ON i.candidate_id=c.id
 WHERE c.module_id=NEW.module_id AND c.version=NEW.version
 AND c.id::text=current_setting('miro.candidate',true) AND i.sha=NEW.sha256_hex
 AND (release_lab_mode(c.module_id) IN ('advisory','off') OR
 (release_lab_mode(c.module_id) IN ('review','auto') AND c.state='approved'
 AND (c.automatic_rule IS NULL OR EXISTS (SELECT FROM effective_release_rule r
 WHERE r.module_id=c.module_id AND r.automatic AND r.id=c.automatic_rule))))) THEN
 RAISE EXCEPTION 'eligible release bundle required';
 END IF;
 RETURN NEW;
END $$;
CREATE FUNCTION lab_matrix_ok(cid uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT count(DISTINCT (split_part(l.cms_version,'.',1),l.scenario))=6 FROM lab_results l
 JOIN release_inputs i ON i.candidate_id=l.candidate_id AND i.variant=l.variant
 WHERE l.candidate_id=cid AND l.details->>'passed'='true' AND l.theme='default'
 AND ((l.variant='legacy' AND (l.cms_version LIKE '2.3.%' OR l.cms_version LIKE '3.%')) OR
      (l.variant='oc4' AND l.cms_version LIKE '4.%'))
$$;
CREATE OR REPLACE FUNCTION check_lab_transition() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE policy text;
BEGIN
 IF NEW.state='approved' AND OLD.state<>'approved' AND (OLD.state<>'review' OR NOT lab_matrix_ok(NEW.id)) THEN
    RAISE EXCEPTION 'incomplete laboratory matrix';
 END IF;
 IF NEW.state='published' AND OLD.state<>'published' THEN
   policy:=release_lab_mode(NEW.module_id);
   IF NEW.id::text IS DISTINCT FROM current_setting('miro.candidate',true) OR policy='pause'
      OR OLD.state='reverted' THEN RAISE EXCEPTION 'publication blocked'; END IF;
   IF policy IN ('review','auto') THEN
     IF OLD.state<>'approved' OR NOT lab_matrix_ok(NEW.id) OR (OLD.automatic_rule IS NOT NULL AND NOT EXISTS
       (SELECT FROM effective_release_rule r WHERE r.module_id=NEW.module_id AND r.automatic AND r.id=OLD.automatic_rule))
     THEN RAISE EXCEPTION 'approval required'; END IF;
   ELSIF policy='off' THEN NEW.background:='off'; NEW.claim:=NULL;
   ELSIF OLD.state IN ('approved','review') AND lab_matrix_ok(NEW.id) THEN NEW.background:='passed';
   ELSIF OLD.state IN ('queued','running','failed') THEN NEW.background:=OLD.state;
   ELSE RAISE EXCEPTION 'invalid advisory state'; END IF;
 END IF;
 IF NEW.state='reverted' THEN NEW.background:=NULL; NEW.claim:=NULL; END IF;
 RETURN NEW;
END $$;
CREATE OR REPLACE VIEW current_lab_evidence AS
 SELECT DISTINCT ON (m.id,l.cms_version,l.php_version,l.theme) m.id module_id,'opencart'::text cms_family,l.cms_version,l.php_version,l.theme,
 'verified'::text status,'lab_sandbox'::text evidence_kind,i.sha archive_sha256,l.tested_at
 FROM release_candidates c JOIN modules m ON m.id=c.module_id AND m.current_version=c.version AND m.seller_id=c.seller_id
 JOIN module_releases r ON r.module_id=m.id AND r.version=c.version AND r.release_status='approved'
 JOIN release_inputs i ON i.candidate_id=c.id JOIN module_release_files f ON f.release_id=r.id AND f.sha256_hex=i.sha
 JOIN lab_results l ON l.candidate_id=c.id AND l.variant=i.variant
 WHERE c.state='published' AND (c.background IS NULL OR c.background='passed') AND lab_matrix_ok(c.id)
 AND l.scenario='clean' AND l.details->>'passed'='true'
 ORDER BY m.id,l.cms_version,l.php_version,l.theme,l.tested_at DESC;
