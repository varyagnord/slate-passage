-- Sber ID (OIDC + PKCE + RqUID + INN scope), Russian Trusted Root/Sub CA auto-updater,
-- and Kontur.Diadoc cross-operator auto-roaming autopilot queue.

-- 1. Extend customer_oauth_config to support 'sber' alongside 'yandex' and 'vk'
ALTER TABLE customer_oauth_config
    DROP CONSTRAINT IF EXISTS customer_oauth_config_provider_check;

ALTER TABLE customer_oauth_config
    ADD CONSTRAINT customer_oauth_config_provider_check
    CHECK (provider IN ('yandex', 'vk', 'sber'));

ALTER TABLE customer_oauth_config
    ADD COLUMN IF NOT EXISTS request_phone BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS request_profile BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS request_inn BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS sber_scope_tier TEXT NOT NULL DEFAULT 'standard'
        CHECK (sber_scope_tier IN ('light', 'standard', 'professional')),
    ADD COLUMN IF NOT EXISTS button_style TEXT NOT NULL DEFAULT 'site_neutral'
        CHECK (button_style IN ('site_neutral', 'brand_filled')),
    ADD COLUMN IF NOT EXISTS placements_json JSONB NOT NULL DEFAULT '{
        "loginAndRegister": true,
        "checkoutOneClick": true,
        "sellerOnboardingAutofill": true,
        "accountLinkedMethods": true
    }'::jsonb;

INSERT INTO customer_oauth_config (
    provider, enabled, auto_register, request_email, request_phone, request_profile, request_inn, sber_scope_tier
)
VALUES ('sber', FALSE, TRUE, TRUE, FALSE, TRUE, FALSE, 'light')
ON CONFLICT (provider) DO NOTHING;

-- Store verified phone & INN returned by Sber ID / VK ID / Yandex ID for 1-click checkout & seller onboarding autofill
ALTER TABLE oauth_accounts DROP CONSTRAINT oauth_accounts_provider_check;
ALTER TABLE oauth_accounts ADD CONSTRAINT oauth_accounts_provider_check
    CHECK (provider IN ('yandex', 'vk', 'sber'));

ALTER TABLE oauth_accounts
    ADD COLUMN IF NOT EXISTS phone TEXT,
    ADD COLUMN IF NOT EXISTS provider_inn TEXT;

-- 2. Russian Trusted Root CA & Sub CA (НУЦ Минцифры) registry with automated background refresh
CREATE TABLE IF NOT EXISTS russian_ca_certificates (
    id                      TEXT PRIMARY KEY,
    common_name             TEXT NOT NULL,
    source_url              TEXT NOT NULL,
    pem_body                TEXT NOT NULL,
    sha256                  TEXT NOT NULL CHECK (char_length(sha256) = 64),
    auto_update_enabled     BOOLEAN NOT NULL DEFAULT TRUE,
    last_checked_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

