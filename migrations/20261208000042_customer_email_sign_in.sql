CREATE TABLE customer_email_login_settings (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    revision BIGINT NOT NULL DEFAULT 0,
    domains TEXT[] NOT NULL
);

INSERT INTO customer_email_login_settings (domains) VALUES (ARRAY[
    'autorambler.ru', 'bk.ru', 'hopmail.ru', 'inbox.ru', 'internet.ru',
    'lenta.ru', 'list.ru', 'mail.ru', 'myram.ru', 'myrambler.ru', 'r0.ru',
    'rambler.ru', 'rambler.ua', 'ro.ru', 'vk.com', 'vk.ru', 'xmail.ru',
    'ya.ru', 'yandex.by', 'yandex.com', 'yandex.kz', 'yandex.ru'
]);

ALTER TABLE customer_oauth_config
    ADD COLUMN trust_native_email BOOLEAN NOT NULL DEFAULT false
    CHECK (NOT trust_native_email OR provider = 'yandex'),
    ADD COLUMN revision BIGINT NOT NULL DEFAULT 0;

CREATE TABLE customer_oauth_email_pending (
    browser_hash BYTEA PRIMARY KEY CHECK (octet_length(browser_hash) = 32),
    provider TEXT NOT NULL REFERENCES customer_oauth_config(provider) ON DELETE CASCADE,
    client_id TEXT NOT NULL,
    config_revision BIGINT NOT NULL,
    subject TEXT NOT NULL,
    name TEXT NOT NULL,
    email TEXT,
    phone TEXT,
    inn TEXT,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX customer_oauth_email_pending_expiry_idx ON customer_oauth_email_pending(expires_at);

CREATE TABLE customer_email_signins (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    browser_hash BYTEA NOT NULL CHECK (octet_length(browser_hash) = 32),
    email TEXT NOT NULL,
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    auth_epoch BIGINT,
    oauth_browser_hash BYTEA REFERENCES customer_oauth_email_pending(browser_hash) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL,
    CHECK (
        (user_id IS NOT NULL AND auth_epoch IS NOT NULL AND oauth_browser_hash IS NULL)
        OR (user_id IS NULL AND auth_epoch IS NULL AND oauth_browser_hash = browser_hash AND oauth_browser_hash IS NOT NULL)
    )
);
CREATE INDEX customer_email_signins_expiry_idx ON customer_email_signins(expires_at);
CREATE INDEX customer_email_signins_oauth_idx ON customer_email_signins(oauth_browser_hash);
