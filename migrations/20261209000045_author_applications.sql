CREATE TABLE author_applications (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    author_name text NOT NULL,
    proposal text NOT NULL,
    submitted_at timestamptz NOT NULL DEFAULT now(),
    status text NOT NULL CHECK (status IN ('pending','approved','rejected')),
    reviewer uuid REFERENCES users(id) ON DELETE SET NULL,
    reviewed_at timestamptz,
    feedback text NOT NULL DEFAULT '',
    mail_due timestamptz
);
CREATE INDEX author_applications_history ON author_applications(user_id,submitted_at DESC);
CREATE UNIQUE INDEX author_applications_pending ON author_applications(user_id) WHERE status='pending';
CREATE INDEX author_application_notifications ON author_applications(mail_due) WHERE mail_due IS NOT NULL;
INSERT INTO author_applications(user_id,author_name,proposal,status)
SELECT id,display_name,'','pending' FROM users WHERE seller_status='pending';
UPDATE site_settings SET value=jsonb_set(jsonb_set(value,'{layout,card_video}','"click"'),'{revision}',to_jsonb((value->>'revision')::bigint+1)), updated_at=now()
WHERE key='presentation' AND value->'layout'->>'card_video'='auto';
