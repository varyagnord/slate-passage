CREATE OR REPLACE VIEW admin_live_sessions AS
 SELECT s.token_hash,s.user_id,u.admin_password_only,
   coalesce(s.passkey_at>now()-interval '10 minutes',false) AS key_fresh,
   u.admin_password_only OR coalesce(s.passkey_at>now()-interval '10 minutes',false) AS confirmed
 FROM admin_sessions s JOIN users u ON u.id=s.user_id
 WHERE s.expires_at>now() AND (u.admin_password_only OR s.passkey_at IS NOT NULL)
   AND u.role_code='superadmin' AND NOT u.is_anonymized;
