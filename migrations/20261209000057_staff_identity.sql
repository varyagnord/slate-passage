ALTER TABLE users DROP CONSTRAINT admin_login_policy,
    ADD CONSTRAINT admin_login_policy CHECK (NOT admin_password_only OR role_code='superadmin'),
    ADD COLUMN staff_fee_bps smallint CHECK (staff_fee_bps IS NULL OR (staff_fee_bps BETWEEN 0 AND 5000 AND role_code='superadmin'));
-- Existing staff can sign in without a hardware or mobile key. Keep enrolled keys.
UPDATE users SET admin_password_only=true WHERE role_code='superadmin';
UPDATE users SET is_seller=true,seller_status='approved'
 WHERE role_code='superadmin' AND seller_status='none' AND NOT is_anonymized;
DELETE FROM admin_pending_auth WHERE purpose='login';
DELETE FROM admin_key_codes WHERE kind='setup' AND user_id IN (SELECT id FROM users WHERE admin_password_only);
ALTER TABLE admin_sessions ADD COLUMN password_at timestamptz;
CREATE VIEW admin_live_sessions AS
 SELECT s.token_hash,s.user_id,u.admin_password_only,
   coalesce(s.passkey_at>now()-interval '10 minutes',false) AS key_fresh,
   coalesce(s.passkey_at>now()-interval '10 minutes',false) OR
      (u.admin_password_only AND coalesce(s.password_at>now()-interval '10 minutes',false)) AS confirmed
 FROM admin_sessions s JOIN users u ON u.id=s.user_id
 WHERE s.expires_at>now() AND (u.admin_password_only OR s.passkey_at IS NOT NULL)
   AND u.role_code='superadmin' AND NOT u.is_anonymized;

CREATE TABLE staff_identities (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    provider text NOT NULL REFERENCES customer_oauth_config,
    client_id text NOT NULL, subject text NOT NULL CHECK(subject <> ''),
    PRIMARY KEY(provider,client_id,subject), UNIQUE(user_id,provider)
);
ALTER TABLE customer_oauth_states DROP CONSTRAINT customer_oauth_states_purpose_check,
    ADD CHECK(purpose IN ('login','link','reauth','admin_login','admin_link')),
    ADD COLUMN admin_session_hash bytea REFERENCES admin_sessions(token_hash) ON DELETE CASCADE,
    ADD CHECK ((purpose='admin_link') = (admin_session_hash IS NOT NULL));

CREATE TABLE staff_link_confirmations (
    token_hash bytea PRIMARY KEY, session_hash bytea NOT NULL REFERENCES admin_sessions(token_hash) ON DELETE CASCADE,
    provider text NOT NULL REFERENCES customer_oauth_config, client_id text NOT NULL, subject text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX staff_link_confirmations_expiry_idx ON staff_link_confirmations(expires_at);
