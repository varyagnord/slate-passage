-- Deep Audit v32: PG19 partial/covering INCLUDE indexes, graph reverse lookups,
-- broadcast dedupe acceleration, and autovacuum/HOT tuning.

-- 1. O(1) broadcast deduplication index for web_push_outbox (used by dispatch_announcement)
CREATE INDEX IF NOT EXISTS idx_web_push_outbox_sub_ann
    ON web_push_outbox (subscription_id, announcement_id)
    WHERE announcement_id IS NOT NULL;

-- 2. Partial indexes for subscription expiration cron scan (grace_until / period_end)
CREATE INDEX IF NOT EXISTS idx_subs_expire_past_due
    ON module_subscriptions (grace_until ASC)
    WHERE status = 'past_due';

CREATE INDEX IF NOT EXISTS idx_subs_expire_period_end
    ON module_subscriptions (current_period_end ASC)
    WHERE status IN ('paused', 'canceled')
       OR (status IN ('active', 'trialing') AND NOT auto_renew);

-- 3. Active renewal_dispatch index for admin subscription dashboard KPIs & ordering
CREATE INDEX IF NOT EXISTS idx_renewal_dispatch_active
    ON renewal_dispatch (started_at DESC)
    WHERE state IN ('sending', 'reconcile');

-- 5. Covering guard index for storage eviction sibling checks & synced backup counts
CREATE INDEX IF NOT EXISTS idx_storage_replicas_evict_guard
    ON storage_object_replicas (object_kind, object_id, storage_key)
    INCLUDE (target_id, role, state);

CREATE INDEX IF NOT EXISTS idx_storage_replicas_backup_synced
    ON storage_object_replicas (target_id)
    WHERE role = 'backup' AND state = 'synced';

-- 6. Reverse edge index for forum topic similarity graph deletes & inbound traversals
CREATE INDEX IF NOT EXISTS idx_forum_topic_relations_reverse
    ON forum_topic_relations (related_topic_id);

-- 7. HOT-update page headroom & autovacuum tuning on notification & messenger outbox tables
ALTER TABLE IF EXISTS user_notifications
    SET (fillfactor = 85, autovacuum_vacuum_scale_factor = 0.05, autovacuum_analyze_scale_factor = 0.02);

ALTER TABLE IF EXISTS author_notify_outbox
    SET (fillfactor = 85, autovacuum_vacuum_scale_factor = 0.05, autovacuum_analyze_scale_factor = 0.02);
