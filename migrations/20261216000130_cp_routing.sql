-- Append-only history. A routing choice cannot move funds or rewrite imported batches.
CREATE TABLE cp_destinations(
 revision bigint PRIMARY KEY CHECK(revision>0), bank text NOT NULL CHECK(bank IN ('sber','tochka','tbank')),
 digest text NOT NULL CHECK(digest ~ '^[0-9a-f]{64}$'), actor uuid NOT NULL REFERENCES users(id),
 changed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE cloudpayments_refund_requests ADD COLUMN next_check timestamptz;
CREATE INDEX cp_pending_verification ON cloudpayments_refund_requests(next_check NULLS FIRST,id)
 WHERE status='sent' AND transaction_id IS NOT NULL;
