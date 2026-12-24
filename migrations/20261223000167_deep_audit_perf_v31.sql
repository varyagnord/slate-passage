-- Deep Audit v31: PG19 queue index fixes, partial covering INCLUDE indexes,
-- HOT-update fillfactor/autovacuum tuning, and query acceleration.

-- 1. Align Web Push outbox queue index with attempts < 6 exhaustion guard (fixes infinite retry scan)
DROP INDEX IF EXISTS idx_web_push_outbox_queue_cov;
CREATE INDEX IF NOT EXISTS idx_web_push_outbox_queue_cov
    ON web_push_outbox (next_retry_at ASC, id)
    INCLUDE (subscription_id, user_id, category, urgency, title, body, url, tag, ttl_secs, is_broadcast, attempts)
    WHERE state IN ('pending', 'failed') AND attempts < 6;

-- 2. Align Web Push stuck-sending recovery index with next_retry_at lease deadline (instead of created_at)
DROP INDEX IF EXISTS idx_web_push_outbox_sending;
CREATE INDEX IF NOT EXISTS idx_web_push_outbox_sending
    ON web_push_outbox (next_retry_at ASC)
    WHERE state = 'sending';

-- 3. Multi-S3 stuck-uploading recovery partial index (O(1) scan)
CREATE INDEX IF NOT EXISTS idx_storage_replicas_uploading
    ON storage_object_replicas (updated_at ASC)
    WHERE state = 'uploading';

-- 4. Covering Index-Only Scan for subscription dashboard/admin KPIs & latest invoice fiscal status
CREATE INDEX IF NOT EXISTS idx_sub_invoices_sub_paid_cov
    ON subscription_invoices (subscription_id, paid_at DESC NULLS LAST)
    INCLUDE (amount_kopecks, fiscal_receipt_status, status)
    WHERE status IN ('paid', 'refunded');

-- 5. Covering partial/state index for subscription fiscal receipt queue dashboard
CREATE INDEX IF NOT EXISTS idx_sub_receipt_jobs_state_created_cov
    ON subscription_receipt_jobs (state, created_at DESC)
    INCLUDE (invoice_id, kind, installment);

-- 6. Align pending email notice queue index with attempts < 5 claim filter
DROP INDEX IF EXISTS idx_sub_notices_pending;
CREATE INDEX IF NOT EXISTS idx_sub_notices_pending_attempts
    ON subscription_notices (created_at ASC)
    WHERE state = 'pending' AND attempts < 5;

-- 7. Covering index for module detail related forum discussions (Index-Only Scan)
CREATE INDEX IF NOT EXISTS idx_forum_topics_module_cov
    ON forum_topics (module_id, has_solution DESC, replies_count DESC, last_post_at DESC)
    INCLUDE (category_id, slug, title)
    WHERE NOT hidden AND module_id IS NOT NULL;

-- 8. Fast unread DM partial index per conversation for seller inbox badge evaluation
CREATE INDEX IF NOT EXISTS idx_direct_messages_conv_unread_fast
    ON direct_messages (conversation_id)
    WHERE NOT is_read;

-- 9. High-churn outbox tables: reserve 15% page headroom for PG19 HOT updates & tighter autovacuum
ALTER TABLE IF EXISTS web_push_outbox
    SET (fillfactor = 85, autovacuum_vacuum_scale_factor = 0.05, autovacuum_analyze_scale_factor = 0.02);
ALTER TABLE IF EXISTS storage_object_replicas
    SET (fillfactor = 85, autovacuum_vacuum_scale_factor = 0.05, autovacuum_analyze_scale_factor = 0.02);
