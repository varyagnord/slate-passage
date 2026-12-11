CREATE TABLE staff_notification_email (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    email text,
    verified_at timestamptz,
    pending_email text,
    pending_digest bytea UNIQUE,
    pending_until timestamptz,
    pending_epoch bigint,
    CHECK ((email IS NULL) = (verified_at IS NULL)),
    CHECK (num_nonnulls(pending_email,pending_digest,pending_until,pending_epoch) IN (0,4))
);
CREATE TABLE staff_conversation_reads (
    staff_id uuid REFERENCES users ON DELETE CASCADE,
    conversation_id uuid REFERENCES conversations ON DELETE CASCADE,
    message_id uuid NOT NULL,
    PRIMARY KEY (staff_id,conversation_id)
);
ALTER TABLE payout_owner_notices ADD COLUMN email_claimed_at timestamptz;
ALTER TABLE payout_owner_notices ADD COLUMN email_finished boolean;
CREATE INDEX user_consents_recent_idx ON user_consents (accepted_at DESC,id DESC);
