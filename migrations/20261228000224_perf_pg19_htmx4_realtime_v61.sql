-- Measured lookups. Keep existing history, batch and time indexes.
SET LOCAL lock_timeout='4s';
CREATE INDEX idx_import_rows_seller_queued_batch ON import_rows(seller,id DESC) INCLUDE(batch) WHERE phase='queued';
CREATE INDEX idx_modules_seller_lower_title ON modules(seller_id,lower(btrim(title)));
CREATE INDEX idx_oss_autopilot_drafts_desk ON oss_autopilot_drafts ((status='draft_ready') DESC,created_at DESC);
CREATE INDEX idx_oss_claims_desk ON oss_claim_requests ((status='pending') DESC,created_at DESC);
CREATE INDEX idx_oss_autopilot_runs_created ON oss_autopilot_runs(created_at DESC);
