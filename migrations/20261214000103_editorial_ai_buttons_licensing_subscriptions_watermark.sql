-- Migration: AI Editorial Nominations, Interactive MAX/Telegram Bot Buttons for All Roles,
-- Deferred Domain Activation, Built-in Ed25519 Licensing Hub, Author Subscriptions (Recurring Billing),
-- and Multi-Layer Anti-Collusion Archive Watermarking.
-- Target: PostgreSQL 19 (UUIDv7, Partial Covering INCLUDE indexes, Window Analytics, LISTEN/NOTIFY).


-- ============================================================================
-- 1. AI EDITORIAL DRAFTS & NOMINATIONS (WITH MAX APPROVAL WORKFLOW)
-- ============================================================================

CREATE TABLE IF NOT EXISTS editorial_ai_settings (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    auto_schedule_cron TEXT NOT NULL DEFAULT '0 10 * * 1', -- Monday 10:00 MSK
    notify_max_admins BOOLEAN NOT NULL DEFAULT TRUE,
    default_autopublish_on_approve BOOLEAN NOT NULL DEFAULT TRUE,
    enabled_nominations TEXT[] NOT NULL DEFAULT ARRAY[
        'top_sales_weekly',
        'top_sales_monthly',
        'breakthrough_nomination',
        'fresh_releases',
        'best_author_month',
        'forum_hot_topic'
    ],
    tone_instruction TEXT NOT NULL DEFAULT 'Экспертный, живой, без воды и клише. Только проверенные цифры из БД.',
    max_articles_per_week SMALLINT NOT NULL DEFAULT 3 CHECK (max_articles_per_week BETWEEN 1 AND 14),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO editorial_ai_settings (singleton) VALUES (TRUE) ON CONFLICT DO NOTHING;

CREATE TABLE IF NOT EXISTS editorial_ai_drafts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    nomination_kind TEXT NOT NULL CHECK (nomination_kind IN (
        'top_sales_weekly',
        'top_sales_monthly',
        'breakthrough_nomination',
        'fresh_releases',
        'best_author_month',
        'forum_hot_topic'
    )),
    period_key TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN (
        'generating', 'draft', 'scheduled', 'published', 'rejected', 'deleted'
    )),
    draft_version INT NOT NULL DEFAULT 1,
    title TEXT NOT NULL,
    slug TEXT NOT NULL,
    excerpt TEXT NOT NULL DEFAULT '',
    content_md TEXT NOT NULL DEFAULT '',
    fact_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb,
    fact_check_passed BOOLEAN NOT NULL DEFAULT FALSE,
    fact_check_warnings TEXT[] NOT NULL DEFAULT '{}',
    mentioned_module_ids UUID[] NOT NULL DEFAULT '{}',
    news_post_id UUID NULL,
    autopublish_requested BOOLEAN NOT NULL DEFAULT FALSE,
    scheduled_publish_at TIMESTAMPTZ NULL,
    max_chat_id BIGINT NULL,
    max_message_id TEXT NULL,
    decided_by_admin_id UUID NULL,
    decided_via TEXT NOT NULL DEFAULT '' CHECK (decided_via IN ('', 'max_button', 'admin_web', 'max_reply')),
    decided_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (nomination_kind, period_key)
);

CREATE INDEX IF NOT EXISTS idx_editorial_ai_drafts_status_created
    ON editorial_ai_drafts (status, created_at DESC)
    INCLUDE (nomination_kind, title, draft_version, fact_check_passed, scheduled_publish_at);

CREATE INDEX IF NOT EXISTS idx_editorial_ai_drafts_scheduled
    ON editorial_ai_drafts (scheduled_publish_at ASC)
    WHERE status = 'scheduled' AND scheduled_publish_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS editorial_draft_revisions (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    draft_id UUID NOT NULL REFERENCES editorial_ai_drafts(id) ON DELETE CASCADE,
    version INT NOT NULL,
    instruction TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    content_md TEXT NOT NULL,
    origin TEXT NOT NULL DEFAULT 'ai_initial' CHECK (origin IN ('ai_initial', 'max_reply_edit', 'admin_web_edit', 'ai_regen')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_editorial_draft_revisions_draft
    ON editorial_draft_revisions (draft_id, version DESC);

-- PG 19 Materialized View for fast fact-grounded module nominations (no OLTP stalls)
CREATE MATERIALIZED VIEW IF NOT EXISTS mv_editorial_module_nominations AS
WITH sales_30d AS (
    SELECT
        i.module_id,
        COUNT(DISTINCT o.id)::BIGINT AS paid_orders_30d,
        COALESCE(SUM(i.qty), 0)::BIGINT AS units_30d,
        COALESCE(SUM(i.line_total_kopecks), 0)::BIGINT AS revenue_kopecks_30d
    FROM order_items i
    JOIN orders o ON o.id = i.order_id
    WHERE o.status = 'paid'
      AND o.paid_at >= now() - INTERVAL '30 days'
    GROUP BY i.module_id
),
sales_prev_30d AS (
    SELECT
        i.module_id,
        COALESCE(SUM(i.qty), 0)::BIGINT AS units_prev_30d
    FROM order_items i
    JOIN orders o ON o.id = i.order_id
    WHERE o.status = 'paid'
      AND o.paid_at >= now() - INTERVAL '60 days'
      AND o.paid_at < now() - INTERVAL '30 days'
    GROUP BY i.module_id
)
SELECT
    m.id AS module_id,
    m.slug,
    m.title,
    m.seller_id,
    u.display_name AS author_name,
    m.price_kopecks,
    m.rating_avg::DOUBLE PRECISION AS rating_avg,
    m.reviews_count,
    m.sales_count AS total_sales,
    COALESCE(s30.paid_orders_30d, 0) AS paid_orders_30d,
    COALESCE(s30.units_30d, 0) AS units_30d,
    COALESCE(s30.revenue_kopecks_30d, 0) AS revenue_kopecks_30d,
    COALESCE(sp.units_prev_30d, 0) AS units_prev_30d,
    (COALESCE(s30.units_30d, 0) - COALESCE(sp.units_prev_30d, 0)) AS growth_delta,
    DENSE_RANK() OVER (ORDER BY COALESCE(s30.units_30d, 0) DESC, m.sales_count DESC) AS sales_rank_30d,
    PERCENT_RANK() OVER (ORDER BY (COALESCE(s30.units_30d, 0) - COALESCE(sp.units_prev_30d, 0)) ASC) AS breakthrough_percentile,
    m.current_version,
    m.updated_at
FROM modules m
JOIN users u ON u.id = m.seller_id
LEFT JOIN sales_30d s30 ON s30.module_id = m.id
LEFT JOIN sales_prev_30d sp ON sp.module_id = m.id
WHERE m.status = 'published'
  AND NOT m.is_demo;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_editorial_nominations_pk
    ON mv_editorial_module_nominations (module_id);

CREATE INDEX IF NOT EXISTS idx_mv_editorial_nominations_rank
    ON mv_editorial_module_nominations (sales_rank_30d ASC, breakthrough_percentile DESC);

-- ============================================================================
-- 2. UNIVERSAL INTERACTIVE BOT BUTTONS (MAX & TELEGRAM) FOR ALL ROLES
-- ============================================================================

CREATE TABLE IF NOT EXISTS user_messenger_bindings (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NULL REFERENCES users(id) ON DELETE CASCADE,
    admin_id UUID NULL,
    role_scope TEXT NOT NULL CHECK (role_scope IN ('admin', 'seller', 'buyer', 'exchange', 'forum')),
    provider TEXT NOT NULL CHECK (provider IN ('telegram', 'max')),
    chat_id BIGINT NOT NULL,
    external_user_id BIGINT NULL,
    handle TEXT NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    notify_updates BOOLEAN NOT NULL DEFAULT TRUE,
    notify_subscriptions BOOLEAN NOT NULL DEFAULT TRUE,
    notify_exchange BOOLEAN NOT NULL DEFAULT TRUE,
    notify_forum BOOLEAN NOT NULL DEFAULT TRUE,
    linked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider, chat_id, role_scope)
);

CREATE INDEX IF NOT EXISTS idx_user_messenger_bindings_user
    ON user_messenger_bindings (user_id, provider)
    WHERE enabled = TRUE AND user_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_user_messenger_bindings_admin
    ON user_messenger_bindings (provider, chat_id)
    WHERE enabled = TRUE AND role_scope = 'admin';

-- Compact action tokens keep Telegram callback_data strictly under 64 bytes
-- while enforcing HMAC verification, optimistic draft_version/rev checks, and auditability.
CREATE TABLE IF NOT EXISTS messenger_action_tokens (
    token_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    short_code TEXT NOT NULL UNIQUE,
    provider TEXT NOT NULL CHECK (provider IN ('telegram', 'max')),
    role_scope TEXT NOT NULL CHECK (role_scope IN ('admin', 'seller', 'buyer', 'exchange', 'forum')),
    actor_user_id UUID NULL,
    actor_admin_id UUID NULL,
    chat_id BIGINT NOT NULL,
    action_kind TEXT NOT NULL,
    target_id UUID NOT NULL,
    expected_version INT NOT NULL DEFAULT 1,
    requires_confirm BOOLEAN NOT NULL DEFAULT FALSE,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    hmac_hex TEXT NOT NULL,
    consumed_at TIMESTAMPTZ NULL,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + INTERVAL '30 days',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_messenger_action_tokens_lookup
    ON messenger_action_tokens (short_code)
    INCLUDE (provider, role_scope, chat_id, action_kind, target_id, expected_version, requires_confirm, hmac_hex, consumed_at, expires_at);

CREATE INDEX IF NOT EXISTS idx_messenger_action_tokens_expiry
    ON messenger_action_tokens (expires_at)
    WHERE consumed_at IS NULL;

-- Tracks awaiting one-shot Reply sessions (e.g. "Reply with AI edit instruction in MAX" or "Reply to review")
CREATE TABLE IF NOT EXISTS messenger_reply_sessions (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    provider TEXT NOT NULL CHECK (provider IN ('telegram', 'max')),
    chat_id BIGINT NOT NULL,
    actor_user_id UUID NULL,
    actor_admin_id UUID NULL,
    session_kind TEXT NOT NULL CHECK (session_kind IN ('editorial_ai_edit', 'review_reply', 'dm_quick_reply', 'domain_change_note')),
    target_id UUID NOT NULL,
    prompt_message_id TEXT NULL,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + INTERVAL '30 minutes',
    consumed_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_messenger_reply_sessions_active
    ON messenger_reply_sessions (provider, chat_id, created_at DESC)
    WHERE consumed_at IS NULL;

CREATE TABLE IF NOT EXISTS messenger_callback_audit (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    provider TEXT NOT NULL,
    external_callback_id TEXT NOT NULL,
    chat_id BIGINT NOT NULL,
    action_kind TEXT NOT NULL,
    target_id UUID NULL,
    outcome TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider, external_callback_id)
);

-- ============================================================================
-- 3. DOMAIN POLICY, DEFERRED ACTIVATION & BUILT-IN ED25519 LICENSING HUB
-- ============================================================================

ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS domain_policy TEXT NOT NULL DEFAULT 'auto'
        CHECK (domain_policy IN ('auto', 'none', 'required_at_checkout', 'optional_after_purchase')),
    ADD COLUMN IF NOT EXISTS allow_test_domain BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS allow_subdomains BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS allow_deferred_domains BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS max_domain_changes SMALLINT NOT NULL DEFAULT 1 CHECK (max_domain_changes BETWEEN 0 AND 10),
    ADD COLUMN IF NOT EXISTS licensing_mode TEXT NOT NULL DEFAULT 'disabled'
        CHECK (licensing_mode IN ('disabled', 'builtin_ed25519', 'seller_webhook')),
    ADD COLUMN IF NOT EXISTS watermark_enabled BOOLEAN NOT NULL DEFAULT TRUE;

ALTER TABLE seller_module_integrations
    ADD COLUMN IF NOT EXISTS allow_deferred_domains BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS send_subscription_events BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS deferred_reply_template TEXT NOT NULL DEFAULT '';

ALTER TABLE order_items
    ADD COLUMN IF NOT EXISTS activation_mode TEXT NOT NULL DEFAULT 'immediate'
        CHECK (activation_mode IN ('immediate', 'deferred')),
    ADD COLUMN IF NOT EXISTS assigned_slots INT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS pending_slots INT NOT NULL DEFAULT 0;

-- Per-module Ed25519 signing keys (anti-universal-patcher: unique pubkey + salt per module)
CREATE TABLE IF NOT EXISTS module_signing_keys (
    module_id UUID PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
    key_id TEXT NOT NULL,
    ed25519_public_b64 TEXT NOT NULL,
    ed25519_pkcs8_cipher BYTEA NOT NULL,
    module_salt TEXT NOT NULL,
    lease_ttl_days SMALLINT NOT NULL DEFAULT 14 CHECK (lease_ttl_days BETWEEN 1 AND 90),
    rotated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS license_grants (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    order_item_id UUID NOT NULL REFERENCES order_items(id) ON DELETE CASCADE,
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    buyer_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    slot_index SMALLINT NOT NULL DEFAULT 1,
    license_key_hash TEXT NOT NULL UNIQUE,
    license_key_cipher BYTEA NOT NULL,
    license_key_masked TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('pending_domain', 'active', 'grace', 'suspended', 'revoked', 'expired')),
    plan_kind TEXT NOT NULL DEFAULT 'perpetual' CHECK (plan_kind IN ('perpetual', 'subscription_active', 'subscription_updates')),
    main_domain TEXT NULL,
    test_domain TEXT NULL,
    allow_subdomains BOOLEAN NOT NULL DEFAULT FALSE,
    domain_changes_used SMALLINT NOT NULL DEFAULT 0,
    rev_epoch INT NOT NULL DEFAULT 1,
    subscription_id UUID NULL,
    expires_at TIMESTAMPTZ NULL,
    grace_until TIMESTAMPTZ NULL,
    last_verified_at TIMESTAMPTZ NULL,
    last_verified_domain TEXT NULL,
    last_oc_version TEXT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (order_item_id, slot_index)
);

-- PG 19 Partial Covering Index for sub-millisecond Index-Only Scan on /api/v1/license/verify
CREATE UNIQUE INDEX IF NOT EXISTS idx_license_lookup_active
    ON license_grants (license_key_hash, module_id)
    INCLUDE (id, status, plan_kind, main_domain, test_domain, allow_subdomains, rev_epoch, expires_at, grace_until)
    WHERE status IN ('active', 'grace', 'pending_domain');

CREATE INDEX IF NOT EXISTS idx_license_grants_buyer
    ON license_grants (buyer_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_license_grants_module_domain
    ON license_grants (module_id, main_domain)
    WHERE main_domain IS NOT NULL AND status IN ('active', 'grace');

CREATE TABLE IF NOT EXISTS license_domain_change_requests (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    license_id UUID NOT NULL REFERENCES license_grants(id) ON DELETE CASCADE,
    buyer_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    old_main_domain TEXT NULL,
    new_main_domain TEXT NOT NULL,
    old_test_domain TEXT NULL,
    new_test_domain TEXT NULL,
    reason TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('auto_approved', 'pending', 'approved', 'rejected')),
    decided_via TEXT NOT NULL DEFAULT '',
    decided_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_domain_change_requests_seller_pending
    ON license_domain_change_requests (seller_id, created_at DESC)
    WHERE status = 'pending';

CREATE TABLE IF NOT EXISTS license_check_logs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    license_id UUID NULL REFERENCES license_grants(id) ON DELETE SET NULL,
    module_id UUID NOT NULL,
    requested_domain TEXT NOT NULL,
    oc_version TEXT NOT NULL DEFAULT '',
    php_version TEXT NOT NULL DEFAULT '',
    verdict TEXT NOT NULL,
    cache_hit BOOLEAN NOT NULL DEFAULT FALSE,
    client_ip_hash TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_license_check_logs_module_time
    ON license_check_logs (module_id, created_at DESC);

-- ============================================================================
-- 4. AUTHOR SUBSCRIPTIONS (RECURRING BILLING + DUNNING + 54-FZ LINKAGE)
-- ============================================================================

CREATE TABLE IF NOT EXISTS module_subscription_plans (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    billing_model TEXT NOT NULL CHECK (billing_model IN ('active_license', 'updates_support')),
    interval_unit TEXT NOT NULL CHECK (interval_unit IN ('monthly', 'quarterly', 'yearly')),
    price_kopecks BIGINT NOT NULL CHECK (price_kopecks >= 10000),
    trial_days SMALLINT NOT NULL DEFAULT 0 CHECK (trial_days BETWEEN 0 AND 30),
    grace_days SMALLINT NOT NULL DEFAULT 5 CHECK (grace_days BETWEEN 1 AND 30),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, code)
);

CREATE INDEX IF NOT EXISTS idx_sub_plans_module_enabled
    ON module_subscription_plans (module_id, price_kopecks ASC)
    WHERE enabled = TRUE;

CREATE TABLE IF NOT EXISTS module_subscriptions (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    plan_id UUID NOT NULL REFERENCES module_subscription_plans(id) ON DELETE RESTRICT,
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    buyer_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    initial_order_id UUID NULL REFERENCES orders(id) ON DELETE SET NULL,
    license_id UUID NULL REFERENCES license_grants(id) ON DELETE SET NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('trialing', 'active', 'past_due', 'paused', 'canceled', 'expired')),
    auto_renew BOOLEAN NOT NULL DEFAULT TRUE,
    payment_provider TEXT NOT NULL DEFAULT 'cloudpayments' CHECK (payment_provider IN ('cloudpayments', 'bank_invoice')),
    payment_token_cipher BYTEA NULL,
    card_last4 TEXT NOT NULL DEFAULT '',
    price_kopecks BIGINT NOT NULL,
    current_period_start TIMESTAMPTZ NOT NULL DEFAULT now(),
    current_period_end TIMESTAMPTZ NOT NULL,
    next_charge_at TIMESTAMPTZ NULL,
    grace_until TIMESTAMPTZ NULL,
    dunning_attempts SMALLINT NOT NULL DEFAULT 0,
    last_charge_error TEXT NOT NULL DEFAULT '',
    canceled_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_subs_due_renewal
    ON module_subscriptions (next_charge_at ASC)
    INCLUDE (id, module_id, seller_id, buyer_id, license_id, status, dunning_attempts, grace_until)
    WHERE status IN ('trialing', 'active', 'past_due') AND auto_renew = TRUE;

CREATE INDEX IF NOT EXISTS idx_subs_buyer
    ON module_subscriptions (buyer_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_subs_seller
    ON module_subscriptions (seller_id, status, updated_at DESC);

CREATE TABLE IF NOT EXISTS subscription_invoices (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    subscription_id UUID NOT NULL REFERENCES module_subscriptions(id) ON DELETE CASCADE,
    cycle_number INT NOT NULL,
    amount_kopecks BIGINT NOT NULL,
    platform_fee_kopecks BIGINT NOT NULL DEFAULT 0,
    seller_net_kopecks BIGINT NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'paid', 'failed', 'refunded')),
    provider_tx_id TEXT NULL,
    fiscal_receipt_status TEXT NOT NULL DEFAULT 'pending' CHECK (fiscal_receipt_status IN ('pending', 'issued', 'failed', 'not_required')),
    period_start TIMESTAMPTZ NOT NULL,
    period_end TIMESTAMPTZ NOT NULL,
    paid_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (subscription_id, cycle_number)
);

-- ============================================================================
-- 5. MULTI-LAYER ANTI-COLLUSION ARCHIVE WATERMARKING & FORENSIC AUDIT
-- ============================================================================

CREATE TABLE IF NOT EXISTS archive_watermark_issues (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    issue_token_hex TEXT NOT NULL UNIQUE, -- Opaque 128-bit encrypted token (zero PII inside archive!)
    tardos_codeword_hex TEXT NOT NULL,    -- Anti-collusion binary codeword for differential-attack attribution
    order_item_id UUID NULL REFERENCES order_items(id) ON DELETE SET NULL,
    order_id UUID NULL REFERENCES orders(id) ON DELETE SET NULL,
    buyer_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    release_file_id UUID NOT NULL,
    version TEXT NOT NULL,
    channels_mask SMALLINT NOT NULL DEFAULT 15, -- bit0=zip_extra, bit1=lehmer_order, bit2=dos_lsb, bit3=ast_safe_meta
    chaff_seed_hex TEXT NOT NULL,
    watermarked_sha256 TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_watermark_issues_module_created
    ON archive_watermark_issues (module_id, created_at DESC)
    INCLUDE (issue_token_hex, tardos_codeword_hex, buyer_id, order_id, version);

CREATE INDEX IF NOT EXISTS idx_watermark_issues_buyer
    ON archive_watermark_issues (buyer_id, created_at DESC);

CREATE TABLE IF NOT EXISTS archive_forensic_checks (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    checked_by_user_id UUID NULL,
    checked_by_admin_id UUID NULL,
    uploaded_filename TEXT NOT NULL,
    uploaded_sha256 TEXT NOT NULL,
    matched_issue_id UUID NULL REFERENCES archive_watermark_issues(id) ON DELETE SET NULL,
    matched_channels TEXT[] NOT NULL DEFAULT '{}',
    confidence_pct SMALLINT NOT NULL DEFAULT 0,
    collusion_suspects JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ============================================================================
-- 6. LISTEN/NOTIFY REAL-TIME WORKER WAKEUP TRIGGERS (ZERO IDLE POLLING)
-- ============================================================================

CREATE OR REPLACE FUNCTION notify_miro_channel() RETURNS TRIGGER AS $$
BEGIN
    PERFORM pg_notify(TG_ARGV[0], NEW.id::TEXT);
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_editorial_drafts_wakeup ON editorial_ai_drafts;
CREATE TRIGGER trg_editorial_drafts_wakeup
    AFTER INSERT OR UPDATE OF status ON editorial_ai_drafts
    FOR EACH ROW EXECUTE FUNCTION notify_miro_channel('editorial_drafts');

DROP TRIGGER IF EXISTS trg_author_outbox_wakeup ON author_notify_outbox;
CREATE TRIGGER trg_author_outbox_wakeup
    AFTER INSERT ON author_notify_outbox
    FOR EACH ROW EXECUTE FUNCTION notify_miro_channel('messenger_outbox');

DROP TRIGGER IF EXISTS trg_license_grants_revoke_notify ON license_grants;
CREATE TRIGGER trg_license_grants_revoke_notify
    AFTER UPDATE OF status, main_domain, test_domain, rev_epoch, expires_at ON license_grants
    FOR EACH ROW EXECUTE FUNCTION notify_miro_channel('license_invalidations');
