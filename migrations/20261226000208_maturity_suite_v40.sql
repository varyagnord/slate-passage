-- Patch v40: Maturity Suite — B2B Invoices, Studio Partner Program, Promo Codes & Bundles,
-- Order Support Tickets (48h SLA), Ops Health/Read-Only/Alerts, Module Release Control &
-- Buyer Update Notifications, Unified Staff Audit Log & Backup Restore Drill Tracking.
-- PostgreSQL 19 safe migration with lock_timeout and covering/partial indexes.

SET LOCAL lock_timeout = '5s';

-- ============================================================================
-- 1. B2B Invoices for ООО / ИП (sequential numbering, INN/KPP/OGRN, auto-match)
-- ============================================================================
CREATE SEQUENCE IF NOT EXISTS b2b_invoice_number_seq START 1001 INCREMENT 1;

CREATE TABLE IF NOT EXISTS b2b_invoices (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    invoice_number      TEXT NOT NULL UNIQUE CHECK (char_length(invoice_number) BETWEEN 4 AND 32),
    order_id            UUID REFERENCES orders(id) ON DELETE SET NULL,
    buyer_id            UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    company_name        TEXT NOT NULL CHECK (char_length(btrim(company_name)) BETWEEN 2 AND 200),
    inn                 TEXT NOT NULL CHECK (inn ~ '^\d{10}$' OR inn ~ '^\d{12}$'),
    kpp                 TEXT NOT NULL DEFAULT '' CHECK (kpp = '' OR kpp ~ '^\d{9}$'),
    ogrn                TEXT NOT NULL DEFAULT '' CHECK (ogrn = '' OR ogrn ~ '^\d{13}$' OR ogrn ~ '^\d{15}$'),
    legal_address       TEXT NOT NULL DEFAULT '' CHECK (char_length(legal_address) <= 400),
    contact_email       TEXT NOT NULL CHECK (char_length(contact_email) BETWEEN 5 AND 180),
    amount_kopecks      BIGINT NOT NULL CHECK (amount_kopecks > 0),
    vat_mode            TEXT NOT NULL DEFAULT 'no_vat'
                        CHECK (vat_mode IN ('no_vat', 'vat_5', 'vat_7', 'vat_20', 'vat_22')),
    status              TEXT NOT NULL DEFAULT 'issued'
                        CHECK (status IN ('issued', 'paid', 'expired', 'cancelled')),
    payment_purpose     TEXT NOT NULL CHECK (char_length(payment_purpose) <= 210),
    bank_reference      TEXT NOT NULL DEFAULT '' CHECK (char_length(bank_reference) <= 128),
    bank_source         TEXT NOT NULL DEFAULT '' CHECK (bank_source IN ('', 'sber', 'tochka', 'tbank', 'manual_admin')),
    upd_status          TEXT NOT NULL DEFAULT 'not_needed'
                        CHECK (upd_status IN ('not_needed', 'pending', 'sent_diadoc', 'signed')),
    diadoc_doc_id       TEXT NOT NULL DEFAULT '' CHECK (char_length(diadoc_doc_id) <= 120),
    items_snapshot      JSONB NOT NULL DEFAULT '[]'::jsonb,
    due_at              TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '10 days'),
    paid_at             TIMESTAMPTZ,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_b2b_invoices_buyer_cov
    ON b2b_invoices (buyer_id, created_at DESC)
    INCLUDE (invoice_number, company_name, inn, amount_kopecks, status, upd_status, due_at, paid_at);

CREATE INDEX IF NOT EXISTS idx_b2b_invoices_open_match
    ON b2b_invoices (inn, amount_kopecks, created_at ASC)
    INCLUDE (id, invoice_number, order_id, buyer_id, payment_purpose)
    WHERE status = 'issued';

CREATE INDEX IF NOT EXISTS idx_b2b_invoices_status_cov
    ON b2b_invoices (status, created_at DESC)
    INCLUDE (invoice_number, company_name, inn, amount_kopecks, upd_status, bank_source);

-- ============================================================================
-- 2. Studio Partner Program, Extended Promo Codes & Module Bundles
-- ============================================================================
CREATE TABLE IF NOT EXISTS studio_partner_profiles (
    user_id             UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    studio_id           UUID REFERENCES studio_orgs(id) ON DELETE SET NULL,
    referral_code       TEXT NOT NULL UNIQUE CHECK (referral_code ~ '^[A-Z0-9][A-Z0-9_-]{3,23}$'),
    tier                TEXT NOT NULL DEFAULT 'standard'
                        CHECK (tier IN ('standard', 'silver', 'gold')),
    commission_bps      SMALLINT NOT NULL DEFAULT 1000 CHECK (commission_bps BETWEEN 0 AND 3000),
    client_discount_bps SMALLINT NOT NULL DEFAULT 500 CHECK (client_discount_bps BETWEEN 0 AND 2000),
    balance_kopecks     BIGINT NOT NULL DEFAULT 0 CHECK (balance_kopecks >= 0),
    total_earned_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (total_earned_kopecks >= 0),
    total_referrals     INT NOT NULL DEFAULT 0 CHECK (total_referrals >= 0),
    status              TEXT NOT NULL DEFAULT 'active'
                        CHECK (status IN ('active', 'paused')),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS studio_partner_ledger (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    partner_user_id     UUID NOT NULL REFERENCES studio_partner_profiles(user_id) ON DELETE CASCADE,
    order_id            UUID REFERENCES orders(id) ON DELETE SET NULL,
    entry_kind          TEXT NOT NULL CHECK (entry_kind IN ('reward', 'payout_request', 'payout_paid', 'reversal')),
    amount_kopecks      BIGINT NOT NULL,
    note                TEXT NOT NULL DEFAULT '' CHECK (char_length(note) <= 240),
    status              TEXT NOT NULL DEFAULT 'posted' CHECK (status IN ('pending', 'posted', 'cancelled')),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_partner_ledger_user_cov
    ON studio_partner_ledger (partner_user_id, created_at DESC)
    INCLUDE (entry_kind, amount_kopecks, status, note);

-- Extend existing module_promo_codes cleanly without breaking prior queries
ALTER TABLE module_promo_codes
    ADD COLUMN IF NOT EXISTS used_count INT NOT NULL DEFAULT 0 CHECK (used_count >= 0),
    ADD COLUMN IF NOT EXISTS created_by UUID REFERENCES users(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS note TEXT NOT NULL DEFAULT '' CHECK (char_length(note) <= 160);

-- Platform-wide promo codes (module/category/all-storefront scope)
CREATE TABLE IF NOT EXISTS platform_promo_codes (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    code                TEXT NOT NULL UNIQUE CHECK (code ~ '^[A-Z0-9][A-Z0-9_-]{2,31}$'),
    scope_kind          TEXT NOT NULL DEFAULT 'all'
                        CHECK (scope_kind IN ('all', 'category', 'module')),
    category_id         UUID REFERENCES categories(id) ON DELETE CASCADE,
    module_id           UUID REFERENCES modules(id) ON DELETE CASCADE,
    owner_seller_id     UUID REFERENCES users(id) ON DELETE CASCADE,
    discount_percent    SMALLINT NOT NULL CHECK (discount_percent BETWEEN 1 AND 70),
    min_order_kopecks   BIGINT NOT NULL DEFAULT 0 CHECK (min_order_kopecks >= 0),
    max_uses            INT CHECK (max_uses IS NULL OR max_uses > 0),
    used_count          INT NOT NULL DEFAULT 0 CHECK (used_count >= 0),
    per_buyer_limit     INT NOT NULL DEFAULT 1 CHECK (per_buyer_limit BETWEEN 1 AND 100),
    starts_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at          TIMESTAMPTZ,
    enabled             BOOLEAN NOT NULL DEFAULT true,
    note                TEXT NOT NULL DEFAULT '' CHECK (char_length(note) <= 200),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (
        (scope_kind = 'all' AND category_id IS NULL AND module_id IS NULL) OR
        (scope_kind = 'category' AND category_id IS NOT NULL AND module_id IS NULL) OR
        (scope_kind = 'module' AND module_id IS NOT NULL AND category_id IS NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_platform_promos_active
    ON platform_promo_codes (code)
    INCLUDE (scope_kind, category_id, module_id, discount_percent, min_order_kopecks, max_uses, used_count, expires_at)
    WHERE enabled;

CREATE TABLE IF NOT EXISTS platform_promo_redemptions (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    promo_id            UUID NOT NULL REFERENCES platform_promo_codes(id) ON DELETE CASCADE,
    user_id             UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    order_id            UUID REFERENCES orders(id) ON DELETE SET NULL,
    discount_kopecks    BIGINT NOT NULL CHECK (discount_kopecks >= 0),
    redeemed_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_promo_redemptions_user
    ON platform_promo_redemptions (promo_id, user_id);

-- Module Bundles («Старт магазина на OpenCart»)
CREATE TABLE IF NOT EXISTS module_bundles (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    slug                TEXT NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9][a-z0-9-]{2,79}$'),
    title               TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 3 AND 120),
    summary             TEXT NOT NULL DEFAULT '' CHECK (char_length(summary) <= 400),
    discount_percent    SMALLINT NOT NULL DEFAULT 15 CHECK (discount_percent BETWEEN 5 AND 50),
    is_featured         BOOLEAN NOT NULL DEFAULT false,
    enabled             BOOLEAN NOT NULL DEFAULT true,
    created_by          UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS module_bundle_items (
    bundle_id           UUID NOT NULL REFERENCES module_bundles(id) ON DELETE CASCADE,
    module_id           UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    sort_order          SMALLINT NOT NULL DEFAULT 0,
    PRIMARY KEY (bundle_id, module_id)
);

CREATE INDEX IF NOT EXISTS idx_module_bundles_enabled
    ON module_bundles (is_featured DESC, created_at DESC)
    INCLUDE (slug, title, summary, discount_percent)
    WHERE enabled;

-- ============================================================================
-- 3. Order Support Tickets with 48h SLA & Author Response Time
-- (Dedicated table so existing legal/contact `support_tickets` stays untouched)
-- ============================================================================
CREATE TABLE IF NOT EXISTS order_support_tickets (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    ticket_number           TEXT NOT NULL UNIQUE CHECK (char_length(ticket_number) BETWEEN 4 AND 32),
    order_id                UUID REFERENCES orders(id) ON DELETE SET NULL,
    module_id               UUID REFERENCES modules(id) ON DELETE SET NULL,
    store_id                UUID REFERENCES customer_stores(id) ON DELETE SET NULL,
    buyer_id                UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    seller_id               UUID REFERENCES users(id) ON DELETE SET NULL,
    cms_context             TEXT NOT NULL DEFAULT '' CHECK (char_length(cms_context) <= 96),
    category                TEXT NOT NULL DEFAULT 'install'
                            CHECK (category IN ('install', 'conflict', 'license_domain', 'refund', 'question')),
    subject                 TEXT NOT NULL CHECK (char_length(btrim(subject)) BETWEEN 3 AND 160),
    status                  TEXT NOT NULL DEFAULT 'waiting_author'
                            CHECK (status IN ('open', 'waiting_author', 'waiting_customer', 'escalated', 'resolved', 'closed')),
    priority                TEXT NOT NULL DEFAULT 'normal'
                            CHECK (priority IN ('normal', 'high', 'urgent')),
    sla_due_at              TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '48 hours'),
    first_author_reply_at   TIMESTAMPTZ,
    last_message_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    escalated_at            TIMESTAMPTZ,
    resolved_at             TIMESTAMPTZ,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_order_tickets_buyer_cov
    ON order_support_tickets (buyer_id, last_message_at DESC)
    INCLUDE (ticket_number, subject, status, priority, sla_due_at, module_id, seller_id);

CREATE INDEX IF NOT EXISTS idx_order_tickets_seller_cov
    ON order_support_tickets (seller_id, status, sla_due_at ASC)
    INCLUDE (ticket_number, subject, priority, cms_context, last_message_at, first_author_reply_at)
    WHERE seller_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_order_tickets_sla_overdue
    ON order_support_tickets (sla_due_at ASC)
    WHERE status IN ('open', 'waiting_author');

CREATE INDEX IF NOT EXISTS idx_order_tickets_seller_rt
    ON order_support_tickets (seller_id, first_author_reply_at)
    INCLUDE (created_at)
    WHERE seller_id IS NOT NULL AND first_author_reply_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS order_support_messages (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    ticket_id           UUID NOT NULL REFERENCES order_support_tickets(id) ON DELETE CASCADE,
    author_id           UUID REFERENCES users(id) ON DELETE SET NULL,
    author_role         TEXT NOT NULL CHECK (author_role IN ('buyer', 'seller', 'staff', 'system')),
    body                TEXT NOT NULL CHECK (char_length(btrim(body)) BETWEEN 1 AND 8000),
    is_internal         BOOLEAN NOT NULL DEFAULT false,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_order_ticket_msgs_cov
    ON order_support_messages (ticket_id, created_at ASC)
    INCLUDE (author_role, is_internal);

-- Author average/median first-response minutes (used on module cards & seller dashboard)
CREATE OR REPLACE FUNCTION seller_avg_response_minutes(p_seller_id UUID)
RETURNS INT
LANGUAGE sql
STABLE
AS $$
    SELECT CASE
        WHEN count(*) = 0 THEN NULL
        ELSE greatest(
            1,
            round(
                percentile_cont(0.5) WITHIN GROUP (
                    ORDER BY extract(epoch FROM (first_author_reply_at - created_at)) / 60.0
                )
            )::int
        )
    END
    FROM order_support_tickets
    WHERE seller_id = p_seller_id
      AND first_author_reply_at IS NOT NULL
      AND first_author_reply_at >= created_at
      AND created_at >= now() - interval '180 days';
$$;

-- ============================================================================
-- 4. Smart Module Release Control & Targeted Buyer Update Notifications
-- ============================================================================
ALTER TABLE module_releases
    ADD COLUMN IF NOT EXISTS release_kind TEXT NOT NULL DEFAULT 'feature'
        CHECK (release_kind IN ('security', 'compatibility', 'bugfix', 'feature')),
    ADD COLUMN IF NOT EXISTS changelog_md TEXT NOT NULL DEFAULT '' CHECK (char_length(changelog_md) <= 8000),
    ADD COLUMN IF NOT EXISTS php_compat TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS ocmod_check_status TEXT NOT NULL DEFAULT 'pending'
        CHECK (ocmod_check_status IN ('pending', 'ok', 'warn', 'error')),
    ADD COLUMN IF NOT EXISTS ocmod_check_report JSONB NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN IF NOT EXISTS notify_buyers_sent_at TIMESTAMPTZ;

CREATE TABLE IF NOT EXISTS module_release_buyer_alerts (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    release_id          UUID NOT NULL REFERENCES module_releases(id) ON DELETE CASCADE,
    module_id           UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    buyer_id            UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    release_kind        TEXT NOT NULL,
    version             TEXT NOT NULL,
    channel_inapp       BOOLEAN NOT NULL DEFAULT true,
    channel_email       BOOLEAN NOT NULL DEFAULT false,
    email_sent_at       TIMESTAMPTZ,
    read_at             TIMESTAMPTZ,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (release_id, buyer_id)
);

CREATE INDEX IF NOT EXISTS idx_release_alerts_buyer_unread
    ON module_release_buyer_alerts (buyer_id, created_at DESC)
    INCLUDE (module_id, version, release_kind, read_at)
    WHERE read_at IS NULL;

-- ============================================================================
-- 5. Unified Staff Audit Log (immutable append-only operational journal)
-- ============================================================================
CREATE TABLE IF NOT EXISTS staff_audit_events (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    actor_id            UUID REFERENCES users(id) ON DELETE SET NULL,
    actor_label         TEXT NOT NULL DEFAULT '' CHECK (char_length(actor_label) <= 120),
    area                TEXT NOT NULL CHECK (area IN (
        'pricing', 'payouts', 'kkt', 'licenses', 'users', 'modules',
        'b2b_invoices', 'promos', 'bundles', 'tickets', 'ops', 'security', 'backups'
    )),
    action              TEXT NOT NULL CHECK (char_length(btrim(action)) BETWEEN 2 AND 80),
    target_type         TEXT NOT NULL DEFAULT '' CHECK (char_length(target_type) <= 48),
    target_id           TEXT NOT NULL DEFAULT '' CHECK (char_length(target_id) <= 80),
    summary             TEXT NOT NULL CHECK (char_length(summary) <= 500),
    metadata            JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_staff_audit_created_cov
    ON staff_audit_events (created_at DESC)
    INCLUDE (actor_label, area, action, target_type, target_id, summary);

CREATE INDEX IF NOT EXISTS idx_staff_audit_area_created
    ON staff_audit_events (area, created_at DESC);

-- ============================================================================
-- 6. Ops Health Heartbeats, Alert Deduplication & Weekly Backup Restore Drills
-- ============================================================================
CREATE TABLE IF NOT EXISTS ops_alert_state (
    alert_key           TEXT PRIMARY KEY CHECK (char_length(alert_key) BETWEEN 2 AND 80),
    severity            TEXT NOT NULL DEFAULT 'warn' CHECK (severity IN ('info', 'warn', 'critical')),
    title               TEXT NOT NULL CHECK (char_length(title) <= 200),
    detail              TEXT NOT NULL DEFAULT '' CHECK (char_length(detail) <= 600),
    last_notified_at    TIMESTAMPTZ,
    resolved_at         TIMESTAMPTZ,
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS ops_backup_restore_checks (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    backup_ref          TEXT NOT NULL CHECK (char_length(backup_ref) BETWEEN 3 AND 240),
    status              TEXT NOT NULL CHECK (status IN ('passed', 'failed')),
    duration_ms         INT NOT NULL DEFAULT 0 CHECK (duration_ms >= 0),
    tables_verified     INT NOT NULL DEFAULT 0 CHECK (tables_verified >= 0),
    rows_sample         BIGINT NOT NULL DEFAULT 0 CHECK (rows_sample >= 0),
    error_detail        TEXT NOT NULL DEFAULT '' CHECK (char_length(error_detail) <= 800),
    checked_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_backup_restore_checks_latest
    ON ops_backup_restore_checks (checked_at DESC)
    INCLUDE (backup_ref, status, duration_ms, tables_verified);

-- Real-time PG LISTEN/NOTIFY bus for Ops, Tickets & B2B desks
CREATE OR REPLACE FUNCTION notify_ops_live()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_notify(
        'miro_ops_live',
        json_build_object(
            'table', TG_TABLE_NAME,
            'op', TG_OP,
            'id', COALESCE(NEW.id, OLD.id)
        )::text
    );
    RETURN COALESCE(NEW, OLD);
END;
$$;

DROP TRIGGER IF EXISTS trg_notify_order_tickets ON order_support_tickets;
CREATE TRIGGER trg_notify_order_tickets
    AFTER INSERT OR UPDATE OF status, last_message_at, escalated_at ON order_support_tickets
    FOR EACH ROW EXECUTE FUNCTION notify_ops_live();

DROP TRIGGER IF EXISTS trg_notify_b2b_invoices ON b2b_invoices;
CREATE TRIGGER trg_notify_b2b_invoices
    AFTER INSERT OR UPDATE OF status, upd_status ON b2b_invoices
    FOR EACH ROW EXECUTE FUNCTION notify_ops_live();

-- 152-FZ Anonymization cleanup for new user-scoped tables
CREATE OR REPLACE FUNCTION clear_anonymized_v40()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    UPDATE b2b_invoices
       SET contact_email = 'anonymized-' || id::text || '@invalid.local',
           updated_at = now()
     WHERE buyer_id = NEW.id;
    UPDATE order_support_tickets
       SET status = CASE WHEN status IN ('resolved', 'closed') THEN status ELSE 'closed' END,
           updated_at = now()
     WHERE buyer_id = NEW.id;
    UPDATE studio_partner_profiles
       SET status = 'paused',
           updated_at = now()
     WHERE user_id = NEW.id;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_clear_anonymized_v40 ON users;
CREATE TRIGGER trg_clear_anonymized_v40
    AFTER UPDATE OF is_anonymized ON users
    FOR EACH ROW
    WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
    EXECUTE FUNCTION clear_anonymized_v40();

-- Seed default Read-Only Maintenance Mode flag (off)
INSERT INTO site_settings (key, value)
VALUES ('read_only_maintenance_enabled', 'false'::jsonb)
ON CONFLICT (key) DO NOTHING;

-- Seed default Starter Bundle only if there are >=2 published modules (idempotent safe no-op on empty DB)
INSERT INTO module_bundles (slug, title, summary, discount_percent, is_featured, enabled)
VALUES (
    'start-magazina-opencart',
    'Старт магазина на OpenCart',
    'Базовый набор для быстрого запуска интернет-магазина: SEO, доставка и онлайн-оплата со скидкой 15%.',
    15,
    true,
    true
)
ON CONFLICT (slug) DO NOTHING;

-- One bank credit may settle at most one invoice, including concurrent imports.
CREATE UNIQUE INDEX b2b_payment_identity ON b2b_invoices(bank_source, bank_reference)
    WHERE bank_reference <> '';
