-- Consolidated Release v33 (P0): First 50 Authors Program (GR-05),
-- Transfer Funnel & Domain Verification (GR-04), Cohort/Margin Indexes (GR-06),
-- and Isolated Automated Test Channels for CI/Staging Rollout.

SET LOCAL lock_timeout = '3s';

-- 1. First 50 Authors Launch Program (5% for 90d -> 10% for next 270d -> base schedule)
CREATE TABLE IF NOT EXISTS author_launch_program (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    slot_number         SMALLINT NOT NULL UNIQUE CHECK (slot_number BETWEEN 1 AND 50),
    seller_id           UUID NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    status              TEXT NOT NULL DEFAULT 'active'
                        CHECK (status IN ('invited', 'active', 'paused', 'completed', 'revoked')),
    invite_code         TEXT NOT NULL UNIQUE CHECK (char_length(invite_code) BETWEEN 8 AND 64),
    referral_cap_bps    SMALLINT NOT NULL DEFAULT 5000 CHECK (referral_cap_bps BETWEEN 0 AND 10000),
    stage1_fee_bps      SMALLINT NOT NULL DEFAULT 500 CHECK (stage1_fee_bps BETWEEN 0 AND 5000),
    stage2_fee_bps      SMALLINT NOT NULL DEFAULT 1000 CHECK (stage2_fee_bps BETWEEN 0 AND 5000),
    started_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    stage1_ends_at      TIMESTAMPTZ NOT NULL,
    stage2_ends_at      TIMESTAMPTZ NOT NULL,
    notice_14d_sent_at  TIMESTAMPTZ,
    stage1_schedule_id  UUID REFERENCES commission_schedules(id) ON DELETE SET NULL,
    stage2_schedule_id  UUID REFERENCES commission_schedules(id) ON DELETE SET NULL,
    enrolled_by         UUID REFERENCES users(id) ON DELETE SET NULL,
    notes               TEXT NOT NULL DEFAULT '' CHECK (char_length(notes) <= 500),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (stage1_ends_at > started_at AND stage2_ends_at > stage1_ends_at)
);

CREATE INDEX IF NOT EXISTS idx_author_launch_active
    ON author_launch_program (stage1_ends_at, stage2_ends_at)
    INCLUDE (seller_id, slot_number, status, referral_cap_bps)
    WHERE status IN ('invited', 'active');

-- 2. GR-04 Transfer Funnel & Active Timing Telemetry
CREATE TABLE IF NOT EXISTS transfer_funnel_events (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    batch_id        UUID,
    stage           TEXT NOT NULL CHECK (
                        stage IN (
                            'started',
                            'domain_verified',
                            'source_loaded',
                            'drafts_created',
                            'published',
                            'abandoned'
                        )
                    ),
    source_kind     TEXT NOT NULL DEFAULT 'unknown' CHECK (char_length(source_kind) <= 48),
    modules_count   INT NOT NULL DEFAULT 0 CHECK (modules_count >= 0),
    active_seconds  INT NOT NULL DEFAULT 0 CHECK (active_seconds >= 0),
    detail          TEXT NOT NULL DEFAULT '' CHECK (char_length(detail) <= 240),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_transfer_funnel_seller_stage
    ON transfer_funnel_events (created_at DESC, stage)
    INCLUDE (seller_id, source_kind, modules_count, active_seconds);

-- 3. GR-04 Seller Domain Verification (DNS TXT / HTML Meta / Owner Manual)
CREATE TABLE IF NOT EXISTS seller_domain_verifications (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    domain          TEXT NOT NULL CHECK (char_length(domain) BETWEEN 3 AND 190),
    method          TEXT NOT NULL CHECK (method IN ('dns_txt', 'meta_tag', 'manual_owner')),
    token           TEXT NOT NULL CHECK (char_length(token) BETWEEN 16 AND 96),
    verified_at     TIMESTAMPTZ,
    verified_by     UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (seller_id, domain)
);

CREATE INDEX IF NOT EXISTS idx_seller_domains_verified
    ON seller_domain_verifications (seller_id, verified_at DESC)
    WHERE verified_at IS NOT NULL;

-- 4. GR-04 Legacy Purchase Verification Claims (migrated customers from external stores)
CREATE TABLE IF NOT EXISTS legacy_purchase_claims (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id       UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    buyer_email     TEXT NOT NULL CHECK (char_length(buyer_email) BETWEEN 5 AND 254),
    external_order  TEXT NOT NULL CHECK (char_length(external_order) BETWEEN 1 AND 120),
    external_source TEXT NOT NULL CHECK (char_length(external_source) BETWEEN 1 AND 64),
    status          TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'verified', 'rejected')),
    verified_by     UUID REFERENCES users(id) ON DELETE SET NULL,
    verified_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, external_source, external_order)
);

-- 5. Isolated Test Channels for Automated CI/Staging Autopublish Verification
ALTER TABLE autopublish_channels
    ADD COLUMN IF NOT EXISTS is_test_channel BOOLEAN NOT NULL DEFAULT false;

CREATE INDEX IF NOT EXISTS idx_autopublish_test_channels
    ON autopublish_channels (provider, id)
    WHERE is_test_channel AND enabled;

CREATE TABLE IF NOT EXISTS autopublish_test_runs (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    channel_id      UUID NOT NULL REFERENCES autopublish_channels(id) ON DELETE CASCADE,
    provider        TEXT NOT NULL,
    cover_source    TEXT NOT NULL DEFAULT 'local',
    status          TEXT NOT NULL CHECK (status IN ('ok', 'failed', 'skipped')),
    remote_ref      TEXT NOT NULL DEFAULT '',
    error_message   TEXT NOT NULL DEFAULT '',
    latency_ms      INT NOT NULL DEFAULT 0,
    triggered_by    TEXT NOT NULL DEFAULT 'ci',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_autopublish_test_runs_recent
    ON autopublish_test_runs (created_at DESC)
    INCLUDE (channel_id, provider, status, cover_source, latency_ms);

-- 6. PG19 Covering Indexes for GR-06 Cohort, Margin, and Per-Module Conversion Reports
CREATE INDEX IF NOT EXISTS idx_orders_cohort_paid
    ON orders (paid_at DESC, buyer_id)
    INCLUDE (id, total_kopecks)
    WHERE status = 'paid' AND paid_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_order_items_margin_rollup
    ON order_items (order_id, seller_id, module_id)
    INCLUDE (qty, line_total_kopecks, platform_fee_kopecks, seller_net_kopecks)
    WHERE refunded_by IS NULL AND line_total_kopecks > 0;
