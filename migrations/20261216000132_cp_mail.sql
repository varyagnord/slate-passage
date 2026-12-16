-- Cursor and operational status only. Raw mail stays in the dedicated mailbox.
CREATE TABLE cp_mail_status(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 epoch bigint NOT NULL DEFAULT 0, last_uid bigint NOT NULL DEFAULT 0,
 checked_at timestamptz, received_at timestamptz, accepted_at timestamptz,
 rejected_at timestamptz, failed_at timestamptz, accepted bigint NOT NULL DEFAULT 0,
 rejected bigint NOT NULL DEFAULT 0, next_poll timestamptz NOT NULL DEFAULT now()
);
INSERT INTO cp_mail_status DEFAULT VALUES;
CREATE INDEX cp_pending_notice ON payout_owner_notices(created_at DESC)
 WHERE read_at IS NULL AND (dedup LIKE 'cp-%' OR dedup LIKE 'refund-delay:%');
