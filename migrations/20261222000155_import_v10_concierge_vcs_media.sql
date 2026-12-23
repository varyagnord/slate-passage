-- Import v10: background AVIF media ingestion, structured changelog/FAQ,
-- 1-click concierge migration requests, and GitHub/GitLab Releases sync.

ALTER TABLE import_rows
    ADD COLUMN IF NOT EXISTS source_images jsonb NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS media_imported_count integer NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS changelog_md text NOT NULL DEFAULT '';

CREATE TABLE IF NOT EXISTS import_concierge_requests (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    seller_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    profile_url text NOT NULL CHECK (length(profile_url) BETWEEN 8 AND 350),
    estimated_modules smallint NOT NULL DEFAULT 10 CHECK (estimated_modules BETWEEN 1 AND 500),
    include_covers boolean NOT NULL DEFAULT true,
    include_docs boolean NOT NULL DEFAULT true,
    include_faq boolean NOT NULL DEFAULT true,
    notes text NOT NULL DEFAULT '' CHECK (length(notes) <= 1000),
    status text NOT NULL DEFAULT 'new' CHECK (status IN ('new', 'in_progress', 'completed', 'cancelled')),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS import_concierge_seller_idx
    ON import_concierge_requests (seller_id, created_at DESC);

CREATE INDEX IF NOT EXISTS import_concierge_open_idx
    ON import_concierge_requests (status, created_at ASC)
    WHERE status IN ('new', 'in_progress');

CREATE TABLE IF NOT EXISTS module_vcs_sync (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    seller_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    provider text NOT NULL CHECK (provider IN ('github', 'gitlab')),
    repo_slug text NOT NULL CHECK (length(repo_slug) BETWEEN 3 AND 200),
    asset_glob text NOT NULL DEFAULT '*.ocmod.zip' CHECK (length(asset_glob) BETWEEN 4 AND 120),
    is_private boolean NOT NULL DEFAULT false,
    token_ciphertext bytea,
    webhook_secret_ciphertext bytea NOT NULL,
    last_tag text NOT NULL DEFAULT '',
    last_status text NOT NULL DEFAULT 'configured',
    last_scan_status text NOT NULL DEFAULT '',
    last_synced_at timestamptz,
    enabled boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (module_id)
);

CREATE INDEX IF NOT EXISTS module_vcs_sync_seller_idx
    ON module_vcs_sync (seller_id, updated_at DESC);
