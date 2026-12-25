-- Consolidated Release v33 (P1):
-- GR-07 Developer Demand Watches, GR-08 My Stores + 4-State Compatibility Evidence,
-- GR-09 Free OpenCart Admin Connector Tokens, GR-10 Module Lab Protocol Contracts,
-- GR-12 Studio Program with Client Isolation, and 152-FZ Anonymization Cascade.

SET LOCAL lock_timeout = '3s';

-- 1. Studio Organizations & Client Isolation (GR-12)
CREATE TABLE IF NOT EXISTS studio_orgs (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    owner_id    UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title       TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 2 AND 120),
    website     TEXT NOT NULL DEFAULT '' CHECK (char_length(website) <= 200),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS studio_members (
    studio_id   UUID NOT NULL REFERENCES studio_orgs(id) ON DELETE CASCADE,
    user_id     UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role        TEXT NOT NULL CHECK (role IN ('owner', 'lead', 'developer', 'client_viewer')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (studio_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_studio_members_user
    ON studio_members (user_id, studio_id)
    INCLUDE (role);

CREATE TABLE IF NOT EXISTS studio_license_transfers (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    studio_id           UUID NOT NULL REFERENCES studio_orgs(id) ON DELETE CASCADE,
    order_item_id       UUID NOT NULL REFERENCES order_items(id) ON DELETE CASCADE,
    from_user_id        UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    to_user_id          UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    author_id           UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    status              TEXT NOT NULL DEFAULT 'pending_author'
                        CHECK (status IN ('pending_author', 'approved', 'rejected', 'completed')),
    reason              TEXT NOT NULL DEFAULT '' CHECK (char_length(reason) <= 300),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_at          TIMESTAMPTZ
);

-- 2. Customer "My Stores" Stack Profiles (GR-08)
CREATE TABLE IF NOT EXISTS customer_stores (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id             UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    studio_id           UUID REFERENCES studio_orgs(id) ON DELETE SET NULL,
    title               TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 1 AND 96),
    domain              TEXT NOT NULL CHECK (char_length(domain) BETWEEN 3 AND 190),
    cms_family          TEXT NOT NULL CHECK (cms_family IN ('opencart', 'ocstore')),
    cms_version         TEXT NOT NULL CHECK (char_length(cms_version) BETWEEN 3 AND 24),
    php_version         TEXT NOT NULL CHECK (char_length(php_version) BETWEEN 3 AND 16),
    theme_name          TEXT NOT NULL DEFAULT 'default' CHECK (char_length(theme_name) <= 64),
    installed_modules   UUID[] NOT NULL DEFAULT '{}',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (user_id, domain)
);

CREATE INDEX IF NOT EXISTS idx_customer_stores_user
    ON customer_stores (user_id, updated_at DESC)
    INCLUDE (title, domain, cms_family, cms_version, php_version, theme_name);

-- 3. Free "Mir OpenCart" Admin Connector Tokens (GR-09)
CREATE TABLE IF NOT EXISTS store_connector_tokens (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id        UUID NOT NULL REFERENCES customer_stores(id) ON DELETE CASCADE,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash      BYTEA NOT NULL UNIQUE,
    scopes          TEXT[] NOT NULL DEFAULT ARRAY['licenses:read', 'updates:read', 'docs:read'],
    plugin_version  TEXT NOT NULL DEFAULT '' CHECK (char_length(plugin_version) <= 32),
    last_seen_at    TIMESTAMPTZ,
    revoked_at      TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_connector_tokens_active
    ON store_connector_tokens (user_id, store_id)
    WHERE revoked_at IS NULL;

-- 4. Four-State Compatibility Evidence & Module Lab Protocols (GR-08 + GR-10)
CREATE TABLE IF NOT EXISTS module_compatibility_evidence (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id       UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    cms_family      TEXT NOT NULL CHECK (cms_family IN ('opencart', 'ocstore')),
    cms_version     TEXT NOT NULL CHECK (char_length(cms_version) BETWEEN 3 AND 24),
    php_version     TEXT NOT NULL CHECK (char_length(php_version) BETWEEN 3 AND 16),
    status          TEXT NOT NULL CHECK (status IN ('verified', 'declared', 'untested', 'conflict')),
    evidence_kind   TEXT NOT NULL CHECK (evidence_kind IN ('lab_sandbox', 'author_declaration', 'buyer_report', 'staff_audit')),
    archive_sha256  TEXT NOT NULL DEFAULT '' CHECK (char_length(archive_sha256) <= 64),
    protocol_notes  TEXT NOT NULL DEFAULT '' CHECK (char_length(protocol_notes) <= 500),
    tested_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, cms_family, cms_version, php_version)
);

CREATE INDEX IF NOT EXISTS idx_compat_evidence_lookup
    ON module_compatibility_evidence (module_id, cms_family, cms_version, php_version)
    INCLUDE (status, evidence_kind, archive_sha256, tested_at);

-- 5. Developer Demand Subscriptions with Consent & Anonymity Threshold (GR-07)
CREATE TABLE IF NOT EXISTS developer_demand_watches (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id             UUID REFERENCES users(id) ON DELETE CASCADE,
    topic_slug          TEXT NOT NULL CHECK (char_length(topic_slug) BETWEEN 2 AND 80),
    oc_version_hint     TEXT NOT NULL DEFAULT '' CHECK (char_length(oc_version_hint) <= 24),
    consent_given_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    unsubscribe_token   UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    notified_at         TIMESTAMPTZ,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (user_id, topic_slug)
);

CREATE INDEX IF NOT EXISTS idx_demand_watches_pending
    ON developer_demand_watches (topic_slug)
    WHERE notified_at IS NULL;

-- 6. 152-FZ Cascade Cleanup on User Anonymization
CREATE OR REPLACE FUNCTION clear_anonymized_stores_and_demand()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    DELETE FROM store_connector_tokens WHERE user_id = NEW.id;
    DELETE FROM customer_stores WHERE user_id = NEW.id;
    DELETE FROM developer_demand_watches WHERE user_id = NEW.id;
    DELETE FROM studio_members WHERE user_id = NEW.id;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_clear_anonymized_stores_and_demand ON users;
CREATE TRIGGER trg_clear_anonymized_stores_and_demand
    AFTER UPDATE OF is_anonymized ON users
    FOR EACH ROW
    WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
    EXECUTE FUNCTION clear_anonymized_stores_and_demand();
