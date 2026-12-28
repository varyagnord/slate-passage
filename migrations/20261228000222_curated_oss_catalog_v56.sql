-- v56: Curated Open-Source Free Catalog (SPDX allowlist, RED lab proof, Featured guard, Author Claim & Opt-out)
SET LOCAL lock_timeout = '5s';

ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS origin_kind TEXT NOT NULL DEFAULT 'author'
        CHECK (origin_kind IN ('author', 'curated_oss'));

CREATE TABLE IF NOT EXISTS module_oss_origins (
    module_id UUID PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
    spdx_license TEXT NOT NULL CHECK (
        spdx_license IN (
            'MIT',
            'BSD-2-Clause',
            'BSD-3-Clause',
            'ISC',
            'Apache-2.0',
            'GPL-2.0-only',
            'GPL-2.0-or-later',
            'GPL-3.0-only',
            'GPL-3.0-or-later'
        )
    ),
    upstream_provider TEXT NOT NULL CHECK (upstream_provider IN ('github', 'gitlab')),
    upstream_repo_url TEXT NOT NULL UNIQUE,
    upstream_author TEXT NOT NULL,
    upstream_commit_sha TEXT NOT NULL DEFAULT '',
    license_file_present BOOLEAN NOT NULL DEFAULT FALSE,
    notice_file_present BOOLEAN NOT NULL DEFAULT FALSE,
    red_lab_screenshots_count SMALLINT NOT NULL DEFAULT 0 CHECK (red_lab_screenshots_count >= 0),
    demand_topic_slug TEXT NOT NULL DEFAULT '',
    curated_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

CREATE TABLE IF NOT EXISTS oss_claim_requests (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    claim_kind TEXT NOT NULL CHECK (claim_kind IN ('claim_ownership', 'opt_out_hide')),
    requester_handle TEXT NOT NULL,
    contact_email TEXT NOT NULL,
    verify_token TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'approved_transferred', 'approved_hidden', 'rejected')),
    decided_by_user_id UUID,
    decided_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

-- Enforce marketplace policy at DB level: curated_oss modules must always be free (0 RUB)
-- and can never displace verified paid authors from the Featured shelf.
CREATE OR REPLACE FUNCTION enforce_curated_oss_module_policy()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.origin_kind = 'curated_oss' THEN
        NEW.is_free := TRUE;
        NEW.price_kopecks := 0;
        NEW.is_featured := FALSE;
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_modules_curated_oss_policy ON modules;
CREATE TRIGGER trg_modules_curated_oss_policy
    BEFORE INSERT OR UPDATE OF origin_kind, is_free, price_kopecks, is_featured
    ON modules
    FOR EACH ROW
    EXECUTE FUNCTION enforce_curated_oss_module_policy();

-- Partial PG19 indexes for zero-overhead storefront lookups and admin queue
CREATE INDEX IF NOT EXISTS idx_modules_curated_oss_free
    ON modules (updated_at DESC, id)
    WHERE origin_kind = 'curated_oss' AND status = 'published';

CREATE INDEX IF NOT EXISTS idx_oss_origins_spdx
    ON module_oss_origins (spdx_license, upstream_provider);

CREATE INDEX IF NOT EXISTS idx_oss_claims_pending
    ON oss_claim_requests (created_at DESC, id)
    WHERE status = 'pending';

ALTER TABLE oss_claim_requests ADD COLUMN requester_id uuid NOT NULL REFERENCES users;
CREATE UNIQUE INDEX oss_claim_open ON oss_claim_requests(module_id,requester_id) WHERE status='pending';
CREATE UNIQUE INDEX oss_origin_unique ON module_oss_origins(lower(upstream_repo_url));
ALTER TABLE module_oss_origins ADD COLUMN tested_candidate uuid NOT NULL REFERENCES release_candidates,
 ADD COLUMN curator uuid NOT NULL REFERENCES users;
