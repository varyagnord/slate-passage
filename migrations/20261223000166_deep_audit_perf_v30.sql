-- Migration v30: Deep Audit PG19 Partial Covering Indexes
-- 1. Subscriptions: Index-Only Scan for upcoming_renewal (incl. auto_renew = FALSE),
--    non-autorenew expiration, and T+1/3/5 dunning sweep without heap fetches.
CREATE INDEX IF NOT EXISTS idx_subs_active_period_cov
    ON module_subscriptions (current_period_end ASC)
    INCLUDE (id, plan_id, module_id, buyer_id, price_kopecks, auto_renew)
    WHERE status IN ('active', 'trialing');

DROP INDEX IF EXISTS idx_subs_dunning_due;
CREATE INDEX IF NOT EXISTS idx_subs_dunning_due_cov
    ON module_subscriptions (next_dunning_at ASC)
    INCLUDE (id, plan_id, module_id, buyer_id, price_kopecks, dunning_attempts, grace_until, current_period_end)
    WHERE status = 'past_due' AND next_dunning_at IS NOT NULL;

-- 2. Multi-S3 Storage: Index-Only target health counts & backup synced rollup
CREATE INDEX IF NOT EXISTS idx_storage_replicas_target_state_cov
    ON storage_object_replicas (target_id, state);

CREATE INDEX IF NOT EXISTS idx_storage_replicas_backup_synced
    ON storage_object_replicas (target_id)
    WHERE role = 'backup' AND state = 'synced';

-- 3. Web Push: Admin platform counts, 24h metrics & stale 'sending' sweep
CREATE INDEX IF NOT EXISTS idx_push_subs_platform_active
    ON web_push_subscriptions (platform)
    WHERE revoked_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_web_push_outbox_stats_cov
    ON web_push_outbox (state, created_at DESC)
    INCLUDE (sent_at);

CREATE INDEX IF NOT EXISTS idx_web_push_outbox_sending
    ON web_push_outbox (created_at)
    WHERE state = 'sending';
