ALTER TABLE users ADD COLUMN email_verified_at TIMESTAMPTZ;
ALTER TABLE users ADD COLUMN auth_epoch BIGINT NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX users_normalized_email_key ON users (lower(btrim(email))) WHERE email IS NOT NULL;

CREATE TABLE customer_sessions (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    fresh_until TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX customer_sessions_user_idx ON customer_sessions(user_id);
CREATE INDEX customer_sessions_expiry_idx ON customer_sessions(expires_at);

CREATE TABLE customer_email_actions (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    purpose TEXT NOT NULL CHECK (purpose IN ('register','add_email','reset')),
    email TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    auth_epoch BIGINT,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX customer_email_actions_expiry_idx ON customer_email_actions(expires_at);

CREATE TABLE auth_rate_limits (
    key BYTEA PRIMARY KEY,
    hits INT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX auth_rate_limits_expiry_idx ON auth_rate_limits(expires_at);

ALTER TABLE admin_sessions ADD COLUMN passkey_at TIMESTAMPTZ;
CREATE TABLE admin_pending_auth (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    auth_epoch BIGINT NOT NULL,
    purpose TEXT NOT NULL CHECK (purpose IN ('login','add_key')),
    ceremony JSONB,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX admin_pending_auth_expiry_idx ON admin_pending_auth(expires_at);

CREATE TABLE admin_key_codes (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('setup','recovery')),
    expires_at TIMESTAMPTZ
);
CREATE INDEX admin_key_codes_user_idx ON admin_key_codes(user_id);

CREATE TABLE customer_oauth_config (
    provider TEXT PRIMARY KEY CHECK (provider IN ('yandex','vk')),
    enabled BOOL NOT NULL DEFAULT false,
    auto_register BOOL NOT NULL DEFAULT false,
    request_email BOOL NOT NULL DEFAULT true,
    client_id TEXT NOT NULL DEFAULT '',
    secret_ciphertext BYTEA
);
INSERT INTO customer_oauth_config (provider) VALUES ('yandex'), ('vk');

CREATE TABLE customer_oauth_states (
    state_hash BYTEA PRIMARY KEY,
    browser_hash BYTEA NOT NULL,
    provider TEXT NOT NULL REFERENCES customer_oauth_config(provider),
    client_id TEXT NOT NULL,
    verifier TEXT NOT NULL,
    purpose TEXT NOT NULL CHECK (purpose IN ('login','link','reauth')),
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    customer_session_hash BYTEA REFERENCES customer_sessions(token_hash) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX customer_oauth_states_expiry_idx ON customer_oauth_states(expires_at);
