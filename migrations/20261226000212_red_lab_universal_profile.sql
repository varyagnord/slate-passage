-- GR-10: Universal Offline Zero-Egress RED Lab Profile & Queue Fairness (v44)
SET LOCAL lock_timeout = '5s';

CREATE OR REPLACE FUNCTION lab_profile_for_slug(module_slug text)
RETURNS text
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT CASE
        WHEN module_slug = 'strizh' THEN 'strizh'
        WHEN module_slug = 'strizh-lite' THEN 'strizh_lite'
        ELSE 'generic_ocmod'
    END
$$;

ALTER TABLE release_candidates
    ADD COLUMN IF NOT EXISTS lab_profile TEXT NOT NULL DEFAULT 'generic_ocmod'
        CHECK (lab_profile IN ('strizh', 'strizh_lite', 'generic_ocmod')),
    ADD COLUMN IF NOT EXISTS evidence_tier TEXT NOT NULL DEFAULT 'generic_smoke'
        CHECK (evidence_tier IN ('verified_deep', 'generic_smoke', 'not_applicable')),
    ADD COLUMN IF NOT EXISTS priority SMALLINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS superseded_by UUID REFERENCES release_candidates(id) ON DELETE SET NULL;

UPDATE release_candidates c
SET lab_profile = lab_profile_for_slug(m.slug),
    evidence_tier = CASE WHEN m.slug IN ('strizh', 'strizh-lite') THEN 'verified_deep' ELSE 'generic_smoke' END
FROM modules m
WHERE m.id = c.module_id
  AND c.lab_profile = 'generic_ocmod'
  AND m.slug IN ('strizh', 'strizh-lite');

CREATE INDEX IF NOT EXISTS idx_release_candidates_seller_recent
    ON release_candidates (seller_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_release_candidates_priority_queue
    ON release_candidates (priority DESC, created_at ASC)
    WHERE state IN ('queued', 'running') OR background IN ('queued', 'running');

CREATE INDEX IF NOT EXISTS idx_release_inputs_cleanup
    ON release_inputs (candidate_id)
    WHERE content IS NOT NULL;

ALTER TABLE lab_results
    ADD COLUMN IF NOT EXISTS lab_profile TEXT NOT NULL DEFAULT 'generic_ocmod'
        CHECK (lab_profile IN ('strizh', 'strizh_lite', 'generic_ocmod')),
    ADD COLUMN IF NOT EXISTS evidence_tier TEXT NOT NULL DEFAULT 'generic_smoke'
        CHECK (evidence_tier IN ('verified_deep', 'generic_smoke', 'not_applicable')),
    ADD COLUMN IF NOT EXISTS network_isolation TEXT NOT NULL DEFAULT 'unverified'
        CHECK (network_isolation IN ('loopback_only', 'unverified')),
    ADD COLUMN IF NOT EXISTS ocmod_not_found_count INTEGER NOT NULL DEFAULT 0 CHECK (ocmod_not_found_count >= 0),
    ADD COLUMN IF NOT EXISTS leftover_tables JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS latency_ratio DOUBLE PRECISION,
    ADD COLUMN IF NOT EXISTS outbound_attempts JSONB NOT NULL DEFAULT '[]'::jsonb;

ALTER TABLE module_compatibility_evidence
    ADD COLUMN IF NOT EXISTS evidence_tier TEXT NOT NULL DEFAULT 'generic_smoke'
        CHECK (evidence_tier IN ('verified_deep', 'generic_smoke', 'not_applicable')),
    ADD COLUMN IF NOT EXISTS lab_profile TEXT NOT NULL DEFAULT 'generic_ocmod'
        CHECK (lab_profile IN ('strizh', 'strizh_lite', 'generic_ocmod')),
    ADD COLUMN IF NOT EXISTS network_isolation TEXT NOT NULL DEFAULT 'unverified'
        CHECK (network_isolation IN ('loopback_only', 'unverified'));

-- A smoke check attests only to the actual variants provided. Deep profiles
-- still require both archives and all six tests. Historical results cannot
-- acquire a new isolation attestation by a column default.
CREATE OR REPLACE FUNCTION lab_matrix_ok(cid uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 WITH candidate AS (
    SELECT id, lab_profile, previous_version FROM release_candidates WHERE id=cid
 ), expected AS (
    SELECT i.variant, v.major, sc.scenario, c.lab_profile
    FROM candidate c JOIN release_inputs i ON i.candidate_id=c.id
    CROSS JOIN (VALUES ('2.3.'),('3.'),('4.')) v(major)
    CROSS JOIN (VALUES ('clean'),('upgrade')) sc(scenario)
    WHERE (i.variant='oc4')=(v.major='4.')
      AND (sc.scenario='clean' OR c.lab_profile<>'generic_ocmod' OR coalesce(c.previous_version,'')<>'')
 )
 SELECT EXISTS (SELECT FROM expected)
 AND ((SELECT lab_profile FROM candidate)='generic_ocmod' OR (SELECT count(*) FROM expected)=6)
 AND NOT EXISTS (
   SELECT FROM expected e WHERE NOT EXISTS (
    SELECT FROM lab_results l WHERE l.candidate_id=cid AND l.variant=e.variant
      AND l.scenario=e.scenario AND l.cms_version LIKE e.major||'%'
      AND l.theme='default' AND l.details->>'passed'='true'
      AND l.lab_profile=e.lab_profile AND l.network_isolation='loopback_only'
      AND l.details->>'network_isolation'='loopback_only'
      AND l.evidence_tier=CASE WHEN e.lab_profile='generic_ocmod' THEN 'generic_smoke' ELSE 'verified_deep' END
   )
 )
$$;

CREATE OR REPLACE VIEW current_lab_evidence AS
SELECT DISTINCT ON (m.id, l.cms_version, l.php_version, l.theme)
    m.id AS module_id,
    'opencart'::text AS cms_family,
    l.cms_version,
    l.php_version,
    l.theme,
    'verified'::text AS status,
    'lab_sandbox'::text AS evidence_kind,
    i.sha AS archive_sha256,
    l.tested_at,
    l.evidence_tier,
    l.lab_profile,
    l.network_isolation
FROM release_candidates c
JOIN modules m ON m.id = c.module_id AND m.current_version = c.version AND m.seller_id = c.seller_id
JOIN module_releases r ON r.module_id = m.id AND r.version = c.version AND r.release_status = 'approved'
JOIN release_inputs i ON i.candidate_id = c.id
JOIN module_release_files f ON f.release_id = r.id AND f.sha256_hex = i.sha
JOIN lab_results l ON l.candidate_id = c.id AND l.variant = i.variant
WHERE c.state = 'published' AND (c.background IS NULL OR c.background = 'passed') AND lab_matrix_ok(c.id)
  AND l.scenario = 'clean'
  AND l.details->>'passed' = 'true'
  AND l.network_isolation = 'loopback_only'
ORDER BY m.id, l.cms_version, l.php_version, l.theme, l.tested_at DESC;
