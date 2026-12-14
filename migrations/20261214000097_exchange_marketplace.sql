-- 20261214000097_exchange_marketplace.sql
-- «Биржа Мир OpenCart»: ТЗ, фикс-услуги (модуль + установка), эскроу по этапам,
-- PRO-подписки исполнителей, анти-обход контактов, OCMOD-скан этапов и арбитраж споров.

CREATE TABLE IF NOT EXISTS exchange_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled BOOLEAN NOT NULL DEFAULT true,
    fee_standard_bps INT NOT NULL DEFAULT 1200 CHECK (fee_standard_bps BETWEEN 0 AND 4000),
    fee_pro_bps INT NOT NULL DEFAULT 800 CHECK (fee_pro_bps BETWEEN 0 AND 4000),
    fee_friendly_bps INT NOT NULL DEFAULT 400 CHECK (fee_friendly_bps BETWEEN 0 AND 2000),
    b2b_surcharge_bps INT NOT NULL DEFAULT 200 CHECK (b2b_surcharge_bps BETWEEN 0 AND 1000),
    pro_monthly_kopecks BIGINT NOT NULL DEFAULT 99000 CHECK (pro_monthly_kopecks >= 0),
    urgent_boost_kopecks BIGINT NOT NULL DEFAULT 49000 CHECK (urgent_boost_kopecks >= 0),
    bid_boost_kopecks BIGINT NOT NULL DEFAULT 19000 CHECK (bid_boost_kopecks >= 0),
    nda_private_kopecks BIGINT NOT NULL DEFAULT 79000 CHECK (nda_private_kopecks >= 0),
    pro_head_start_minutes INT NOT NULL DEFAULT 30 CHECK (pro_head_start_minutes BETWEEN 0 AND 1440),
    auto_accept_days INT NOT NULL DEFAULT 5 CHECK (auto_accept_days BETWEEN 1 AND 30),
    require_ocmod_scan BOOLEAN NOT NULL DEFAULT true,
    require_npd_check_before_payout BOOLEAN NOT NULL DEFAULT true,
    allow_b2b_nominal_escrow BOOLEAN NOT NULL DEFAULT true,
    notify_tg_max_on_new_task BOOLEAN NOT NULL DEFAULT true,
    notify_email_bridge BOOLEAN NOT NULL DEFAULT true,
    anti_bypass_guard_enabled BOOLEAN NOT NULL DEFAULT true,
    ai_brief_enabled BOOLEAN NOT NULL DEFAULT true,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO exchange_settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS exchange_pro_subscriptions (
    seller_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'expired', 'cancelled')),
    price_kopecks BIGINT NOT NULL DEFAULT 99000 CHECK (price_kopecks >= 0),
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    auto_renew BOOLEAN NOT NULL DEFAULT true,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_pro_active
    ON exchange_pro_subscriptions (expires_at DESC)
    WHERE status = 'active';

CREATE TABLE IF NOT EXISTS exchange_fixed_services (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT NOT NULL UNIQUE,
    module_id UUID REFERENCES modules(id) ON DELETE SET NULL,
    author_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    oc_versions TEXT NOT NULL DEFAULT 'ocStore 3.x / OpenCart 3.x–4.x',
    price_kopecks BIGINT NOT NULL CHECK (price_kopecks > 0),
    turnaround_days INT NOT NULL DEFAULT 2 CHECK (turnaround_days BETWEEN 1 AND 60),
    fee_bps INT NOT NULL DEFAULT 1000 CHECK (fee_bps BETWEEN 0 AND 4000),
    orders_count INT NOT NULL DEFAULT 0,
    active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_fixed_services_active
    ON exchange_fixed_services (active, orders_count DESC, created_at DESC);

CREATE TABLE IF NOT EXISTS exchange_tasks (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT NOT NULL UNIQUE,
    buyer_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    forum_topic_id UUID REFERENCES forum_topics(id) ON DELETE SET NULL,
    matched_module_id UUID REFERENCES modules(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    spec_markdown TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT 'custom-dev',
    oc_version TEXT NOT NULL DEFAULT 'ocStore 3.0.3.7',
    php_version TEXT NOT NULL DEFAULT 'PHP 8.1',
    theme_name TEXT NOT NULL DEFAULT 'Unishop2 / Journal3',
    budget_min_kopecks BIGINT NOT NULL CHECK (budget_min_kopecks >= 0),
    budget_max_kopecks BIGINT NOT NULL CHECK (budget_max_kopecks >= budget_min_kopecks),
    deadline_days INT NOT NULL DEFAULT 7 CHECK (deadline_days BETWEEN 1 AND 180),
    settlement_mode TEXT NOT NULL DEFAULT 'b2c_cloudpayments'
        CHECK (settlement_mode IN ('b2c_cloudpayments', 'b2b_elba_nominal')),
    is_urgent BOOLEAN NOT NULL DEFAULT false,
    is_private_nda BOOLEAN NOT NULL DEFAULT false,
    is_friendly_repeat BOOLEAN NOT NULL DEFAULT false,
    boost_paid_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (boost_paid_kopecks >= 0),
    ai_complexity TEXT NOT NULL DEFAULT 'medium' CHECK (ai_complexity IN ('simple', 'medium', 'complex')),
    ai_estimated_min_kopecks BIGINT NOT NULL DEFAULT 0,
    ai_estimated_max_kopecks BIGINT NOT NULL DEFAULT 0,
    bids_count INT NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK (status IN ('draft', 'open', 'in_deal', 'completed', 'cancelled')),
    visible_to_all_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_tasks_feed
    ON exchange_tasks (status, is_urgent DESC, created_at DESC)
    WHERE is_private_nda = false;

CREATE INDEX IF NOT EXISTS idx_exchange_tasks_cat
    ON exchange_tasks (category, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_exchange_tasks_visible_all
    ON exchange_tasks (visible_to_all_at DESC)
    WHERE status = 'open';

CREATE INDEX IF NOT EXISTS idx_exchange_tasks_fts
    ON exchange_tasks
    USING GIN (to_tsvector('russian', title || ' ' || summary || ' ' || oc_version));

CREATE TABLE IF NOT EXISTS exchange_bids (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id UUID NOT NULL REFERENCES exchange_tasks(id) ON DELETE CASCADE,
    executor_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    price_kopecks BIGINT NOT NULL CHECK (price_kopecks > 0),
    days INT NOT NULL CHECK (days BETWEEN 1 AND 180),
    pitch TEXT NOT NULL,
    is_boosted BOOLEAN NOT NULL DEFAULT false,
    boost_paid_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (boost_paid_kopecks >= 0),
    contact_leak_flagged BOOLEAN NOT NULL DEFAULT false,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'accepted', 'rejected', 'withdrawn')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (task_id, executor_id)
);

CREATE INDEX IF NOT EXISTS idx_exchange_bids_task
    ON exchange_bids (task_id, is_boosted DESC, created_at ASC);

CREATE TABLE IF NOT EXISTS exchange_deals (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deal_number TEXT NOT NULL UNIQUE,
    task_id UUID REFERENCES exchange_tasks(id) ON DELETE SET NULL,
    fixed_service_id UUID REFERENCES exchange_fixed_services(id) ON DELETE SET NULL,
    buyer_id UUID NOT NULL REFERENCES users(id),
    executor_id UUID NOT NULL REFERENCES users(id),
    CHECK (buyer_id <> executor_id),
    title TEXT NOT NULL,
    settlement_channel TEXT NOT NULL
        CHECK (settlement_channel IN ('b2c_cloudpayments_54fz', 'b2b_elba_nominal_edo')),
    fee_tier TEXT NOT NULL
        CHECK (fee_tier IN ('standard', 'pro', 'friendly_repeat')),
    gross_kopecks BIGINT NOT NULL CHECK (gross_kopecks > 0),
    applied_fee_bps INT NOT NULL CHECK (applied_fee_bps >= 0),
    b2b_surcharge_bps INT NOT NULL DEFAULT 0 CHECK (b2b_surcharge_bps >= 0),
    platform_fee_kopecks BIGINT NOT NULL CHECK (platform_fee_kopecks >= 0),
    executor_net_kopecks BIGINT NOT NULL CHECK (executor_net_kopecks >= 0),
    CHECK (platform_fee_kopecks + executor_net_kopecks <= gross_kopecks),
    payment_hold_status TEXT NOT NULL DEFAULT 'pending_hold'
        CHECK (payment_hold_status IN (
            'pending_hold', 'held_in_escrow', 'b2b_invoice_issued',
            'b2b_funded_nominal', 'released', 'split_dispute', 'refunded'
        )),
    cloudpayments_tx_id TEXT,
    fiscal_54fz_receipt_id TEXT,
    elba_document_id UUID,
    nominal_account_id UUID,
    payout_bank TEXT NOT NULL DEFAULT 'tochka' CHECK (payout_bank IN ('tochka', 'tbank')),
    npd_check_status TEXT NOT NULL DEFAULT 'pending'
        CHECK (npd_check_status IN (
            'pending', 'npd_active', 'npd_not_required_ip_ooo', 'npd_inactive_blocked'
        )),
    direct_thread_id UUID,
    status TEXT NOT NULL DEFAULT 'escrow_funded'
        CHECK (status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'completed', 'disputed', 'cancelled')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_deals_buyer
    ON exchange_deals (buyer_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_exchange_deals_executor
    ON exchange_deals (executor_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS exchange_milestones (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deal_id UUID NOT NULL REFERENCES exchange_deals(id) ON DELETE CASCADE,
    position INT NOT NULL CHECK (position >= 1),
    title TEXT NOT NULL,
    amount_kopecks BIGINT NOT NULL CHECK (amount_kopecks > 0),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'in_progress', 'submitted', 'accepted', 'disputed', 'refunded')),
    deliverable_archive_name TEXT,
    ocmod_scan_status TEXT NOT NULL DEFAULT 'not_uploaded'
        CHECK (ocmod_scan_status IN ('not_uploaded', 'clean', 'warning', 'critical_blocked')),
    ocmod_scan_summary TEXT,
    act_pep_signed BOOLEAN NOT NULL DEFAULT false,
    auto_accept_at TIMESTAMPTZ,
    accepted_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (deal_id, position)
);

CREATE INDEX IF NOT EXISTS idx_exchange_milestones_auto_accept
    ON exchange_milestones (auto_accept_at)
    WHERE status = 'submitted' AND auto_accept_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS exchange_disputes (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deal_id UUID NOT NULL REFERENCES exchange_deals(id) ON DELETE CASCADE,
    milestone_id UUID REFERENCES exchange_milestones(id) ON DELETE SET NULL,
    opened_by UUID NOT NULL REFERENCES users(id),
    reason TEXT NOT NULL,
    ai_arbitration_summary TEXT,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK (status IN ('open', 'resolved_buyer_refund', 'resolved_executor_release', 'resolved_split')),
    buyer_refund_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (buyer_refund_kopecks >= 0),
    executor_release_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (executor_release_kopecks >= 0),
    platform_fee_retained_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (platform_fee_retained_kopecks >= 0),
    resolved_by UUID REFERENCES users(id),
    resolved_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_disputes_open
    ON exchange_disputes (created_at DESC)
    WHERE status = 'open';
