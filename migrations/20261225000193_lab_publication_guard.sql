-- Status is authoritative only for the exact six receipts. A new revision needs fresh review.
CREATE FUNCTION check_lab_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.state IN ('approved','published') AND NEW.state IS DISTINCT FROM OLD.state THEN
   IF (NEW.state='approved' AND OLD.state<>'review') OR (NEW.state='published' AND OLD.state<>'approved') OR
   (SELECT count(DISTINCT (split_part(l.cms_version,'.',1),l.scenario)) FROM lab_results l
     JOIN release_inputs i ON i.candidate_id=l.candidate_id AND i.variant=l.variant
     WHERE l.candidate_id=NEW.id AND l.details->>'passed'='true' AND l.theme='default'
       AND ((l.variant='legacy' AND (l.cms_version LIKE '2.3.%' OR l.cms_version LIKE '3.%')) OR
            (l.variant='oc4' AND l.cms_version LIKE '4.%')))<>6 THEN
      RAISE EXCEPTION 'incomplete laboratory matrix';
   END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER check_lab_transition BEFORE UPDATE OF state ON release_candidates
 FOR EACH ROW EXECUTE FUNCTION check_lab_transition();
CREATE INDEX release_candidates_owner ON release_candidates(seller_id,created_at DESC);
CREATE UNIQUE INDEX one_published_candidate ON release_candidates(module_id,version) WHERE state='published';
CREATE TABLE lab_delivery_checks(
 candidate_id uuid PRIMARY KEY REFERENCES release_candidates ON DELETE CASCADE,
 checked_at timestamptz NOT NULL DEFAULT now(),
 checked_revision bigint NOT NULL,
 checked_by uuid REFERENCES seller_api_tokens ON DELETE SET NULL
);
CREATE VIEW actual_compatibility AS
 SELECT * FROM current_lab_evidence
 UNION ALL
 SELECT ev.module_id,ev.cms_family,ev.cms_version,ev.php_version,'*',ev.status,ev.evidence_kind,ev.archive_sha256,ev.tested_at
 FROM module_compatibility_evidence ev JOIN modules m ON m.id=ev.module_id
 WHERE ev.status IN ('declared','conflict') AND EXISTS (
   SELECT FROM module_releases r JOIN module_release_files f ON f.release_id=r.id
   WHERE r.module_id=m.id AND r.version=m.current_version AND r.release_status='approved'
   AND f.sha256_hex=ev.archive_sha256
 );
