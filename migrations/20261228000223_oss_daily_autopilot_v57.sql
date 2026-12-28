-- v57: Daily OSS Autopilot (4-tier demand waterfall, 30-day cache, drafts, run log, repo blocklist)

CREATE TABLE IF NOT EXISTS oss_autopilot_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    run_hour_msk SMALLINT NOT NULL DEFAULT 4 CHECK (run_hour_msk BETWEEN 0 AND 23),
    daily_limit SMALLINT NOT NULL DEFAULT 1 CHECK (daily_limit BETWEEN 1 AND 3),
    min_quality_score SMALLINT NOT NULL DEFAULT 70 CHECK (min_quality_score BETWEEN 50 AND 95),
    max_commit_age_months SMALLINT NOT NULL DEFAULT 24 CHECK (max_commit_age_months BETWEEN 3 AND 60),
    protect_paid_authors BOOLEAN NOT NULL DEFAULT TRUE,
    enabled_tiers TEXT[] NOT NULL DEFAULT ARRAY[
        'internal_demand',
        'webmaster_gsc',
        'free_suggest',
        'packagist',
        'github_gap'
    ],
    wordstat_folder_id TEXT NOT NULL DEFAULT '',
    wordstat_cache_ttl_days SMALLINT NOT NULL DEFAULT 30 CHECK (wordstat_cache_ttl_days BETWEEN 7 AND 90),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

INSERT INTO oss_autopilot_settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS oss_demand_signal_cache (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    normalized_phrase TEXT NOT NULL,
    source_tier TEXT NOT NULL CHECK (
        source_tier IN (
            'internal_demand',
            'webmaster_gsc',
            'free_suggest',
            'packagist',
            'github_gap',
            'wordstat_api'
        )
    ),
    monthly_demand INTEGER NOT NULL DEFAULT 0 CHECK (monthly_demand >= 0),
    target_build TEXT NOT NULL DEFAULT 'OpenCart 4.1',
    category_hint TEXT NOT NULL DEFAULT 'SEO и маркетинг',
    fetched_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (statement_timestamp() + INTERVAL '30 days'),
    UNIQUE (normalized_phrase, source_tier)
);

CREATE INDEX IF NOT EXISTS idx_oss_demand_cache_expires
    ON oss_demand_signal_cache (source_tier, expires_at DESC);

CREATE TABLE IF NOT EXISTS oss_autopilot_drafts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    upstream_repo_url TEXT NOT NULL,
    upstream_provider TEXT NOT NULL DEFAULT 'github' CHECK (upstream_provider IN ('github', 'gitlab')),
    upstream_author TEXT NOT NULL,
    upstream_commit_sha TEXT NOT NULL DEFAULT '',
    spdx_license TEXT NOT NULL,
    license_file_present BOOLEAN NOT NULL DEFAULT TRUE,
    notice_file_present BOOLEAN NOT NULL DEFAULT FALSE,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    description_ru TEXT NOT NULL,
    cover_asset_path TEXT NOT NULL DEFAULT '/static/brand/oss-schema-jsonld.jpg',
    quality_score SMALLINT NOT NULL CHECK (quality_score BETWEEN 0 AND 100),
    red_lab_passed BOOLEAN NOT NULL DEFAULT FALSE,
    red_lab_stack TEXT[] NOT NULL DEFAULT ARRAY['OpenCart 4.1', 'ocStore 3.0', 'PHP 8.3'],
    red_lab_screenshots_count SMALLINT NOT NULL DEFAULT 0,
    stripped_links_count INTEGER NOT NULL DEFAULT 0,
    demand_topic TEXT NOT NULL,
    demand_source_tier TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'draft_ready' CHECK (
        status IN ('draft_ready', 'published', 'rejected_blocked')
    ),
    published_module_id UUID REFERENCES modules(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

CREATE INDEX IF NOT EXISTS idx_oss_autopilot_drafts_status_created
    ON oss_autopilot_drafts (status, created_at DESC);

CREATE TABLE IF NOT EXISTS oss_autopilot_runs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    run_date DATE NOT NULL DEFAULT CURRENT_DATE,
    selected_topic TEXT NOT NULL DEFAULT '',
    source_tier TEXT,
    candidates_scanned INTEGER NOT NULL DEFAULT 0,
    candidates_rejected INTEGER NOT NULL DEFAULT 0,
    outcome TEXT NOT NULL CHECK (
        outcome IN (
            'draft_ready',
            'skipped_no_quality_match',
            'skipped_all_covered',
            'skipped_disabled'
        )
    ),
    skip_reason TEXT NOT NULL DEFAULT '',
    draft_id UUID REFERENCES oss_autopilot_drafts(id) ON DELETE SET NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

CREATE INDEX IF NOT EXISTS idx_oss_autopilot_runs_date
    ON oss_autopilot_runs (run_date DESC, created_at DESC);

CREATE TABLE IF NOT EXISTS oss_repo_blocklist (
    upstream_repo_url TEXT PRIMARY KEY,
    reason TEXT NOT NULL DEFAULT 'Отклонено администратором',
    blocked_by_admin_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);


CREATE UNIQUE INDEX oss_draft_open ON oss_autopilot_drafts(lower(upstream_repo_url)) WHERE status<>'rejected_blocked';
ALTER TABLE oss_autopilot_drafts ALTER COLUMN license_file_present SET DEFAULT false,
 ALTER COLUMN red_lab_stack SET DEFAULT '{}';
