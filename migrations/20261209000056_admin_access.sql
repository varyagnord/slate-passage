ALTER TABLE users ADD COLUMN admin_password_only boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT admin_login_policy CHECK (NOT admin_password_only OR
        (role_code='superadmin' AND id<>'019af100-0000-7000-0000-000000000001'));
-- Before this release a session without a passkey timestamp was never valid.
DELETE FROM admin_sessions WHERE passkey_at IS NULL;

CREATE TABLE admin_access_grants (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    token_hash bytea NOT NULL UNIQUE CHECK(octet_length(token_hash)=32),
    purpose text NOT NULL CHECK(purpose IN ('invite','recover')),
    auth_epoch bigint NOT NULL, expires_at timestamptz NOT NULL
);
ALTER TABLE admin_pending_auth DROP CONSTRAINT admin_pending_auth_purpose_check,
    ADD CHECK(purpose IN ('login','add_key','access','verify')),
    ADD COLUMN grant_hash bytea REFERENCES admin_access_grants(token_hash) ON DELETE CASCADE,
    ADD COLUMN new_password_hash text,
    ADD COLUMN parent_session bytea REFERENCES admin_sessions(token_hash) ON DELETE CASCADE,
    ADD CHECK ((purpose='access') = (grant_hash IS NOT NULL AND new_password_hash IS NOT NULL)),
    ADD CHECK ((purpose='verify') = (parent_session IS NOT NULL));
CREATE TABLE admin_access_events (
    id uuid PRIMARY KEY DEFAULT uuidv7(), occurred_at timestamptz NOT NULL DEFAULT now(),
    actor_id uuid NOT NULL REFERENCES users, target_id uuid NOT NULL REFERENCES users,
    action text NOT NULL
);
