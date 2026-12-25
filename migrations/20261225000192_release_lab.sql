CREATE TABLE release_candidates(
 id uuid PRIMARY KEY DEFAULT uuidv7(),module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
 seller_id uuid NOT NULL REFERENCES users ON DELETE CASCADE, version text NOT NULL,previous_version text NOT NULL,
 revision bigint NOT NULL,request_hash bytea NOT NULL CHECK(octet_length(request_hash)=32),
 manifest jsonb NOT NULL, state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','running','failed','review','approved','published','reverted')),
 created_at timestamptz NOT NULL DEFAULT now(),attempts integer NOT NULL DEFAULT 0,claim uuid,lease_until timestamptz,
 report jsonb NOT NULL DEFAULT '{}',approved_at timestamptz, published_at timestamptz, before_docs jsonb, before_changelog text,
 UNIQUE(module_id,version,request_hash,revision)
);
CREATE INDEX release_candidate_queue ON release_candidates(created_at) WHERE state IN ('queued','running');
CREATE TABLE release_inputs(
 candidate_id uuid REFERENCES release_candidates ON DELETE CASCADE, variant text CHECK(variant IN ('legacy','oc4')),
 filename text NOT NULL, sha text NOT NULL, content bytea CHECK(octet_length(content)<=33554432),
 PRIMARY KEY(candidate_id,variant), CHECK(content IS NULL OR encode(sha256(content),'hex')=sha)
);
CREATE TABLE lab_results(
 candidate_id uuid REFERENCES release_candidates ON DELETE CASCADE,
 variant text NOT NULL, cms_version text NOT NULL, php_version text NOT NULL, theme text NOT NULL,
 scenario text NOT NULL CHECK(scenario IN ('clean','upgrade')), image_sha text NOT NULL, runner_sha text NOT NULL,
 tested_at timestamptz NOT NULL DEFAULT now(), details jsonb NOT NULL,
 PRIMARY KEY(candidate_id,cms_version,php_version,theme,scenario),
 FOREIGN KEY(candidate_id,variant) REFERENCES release_inputs
);
CREATE TABLE lab_screens(
 candidate_id uuid REFERENCES release_candidates ON DELETE CASCADE, name text NOT NULL,
 png bytea NOT NULL CHECK(octet_length(png)<=8388608), PRIMARY KEY(candidate_id,name)
);
CREATE VIEW current_lab_evidence AS
 SELECT DISTINCT ON (m.id,l.cms_version,l.php_version,l.theme) m.id module_id,'opencart'::text cms_family,l.cms_version,l.php_version,l.theme,
 'verified'::text status,'lab_sandbox'::text evidence_kind,i.sha archive_sha256,l.tested_at
 FROM release_candidates c JOIN modules m ON m.id=c.module_id AND m.current_version=c.version AND m.seller_id=c.seller_id
 JOIN module_releases r ON r.module_id=m.id AND r.version=c.version AND r.release_status='approved'
 JOIN release_inputs i ON i.candidate_id=c.id JOIN module_release_files f ON f.release_id=r.id AND f.sha256_hex=i.sha
 JOIN lab_results l ON l.candidate_id=c.id AND l.variant=i.variant
 WHERE c.state='published' AND l.scenario='clean' AND l.details->>'passed'='true'
 ORDER BY m.id,l.cms_version,l.php_version,l.theme,l.tested_at DESC;
CREATE FUNCTION require_lab_candidate() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM modules m WHERE m.id=NEW.module_id AND m.slug IN ('strizh','strizh-lite') AND m.status='published')
 AND NOT EXISTS(SELECT FROM release_candidates c JOIN release_inputs i ON i.candidate_id=c.id
 WHERE c.module_id=NEW.module_id AND c.version=NEW.version AND c.state='approved'
 AND c.id::text=current_setting('miro.candidate',true) AND i.sha=NEW.sha256_hex) THEN
 RAISE EXCEPTION 'approved release bundle required';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER require_lab_before_insert BEFORE INSERT ON module_releases FOR EACH ROW EXECUTE FUNCTION require_lab_candidate();
