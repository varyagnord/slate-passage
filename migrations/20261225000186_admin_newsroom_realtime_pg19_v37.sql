-- Patch v37: PostgreSQL 19 covering & partial indexes for instant admin sidebar counts
-- and real-time /admin/newsroom 7-day summary / active-run lookups.
SET lock_timeout = '5s';

CREATE INDEX IF NOT EXISTS idx_newsroom_runs_recent_cover
    ON newsroom_runs (created_at DESC)
    INCLUDE (status, mode, draft_id);

CREATE INDEX IF NOT EXISTS idx_ai_blog_drafts_ready_author_partial
    ON ai_blog_drafts (author_id)
    WHERE status = 'ready';

CREATE INDEX IF NOT EXISTS idx_autopublish_outbox_failed_recent_partial
    ON autopublish_outbox (updated_at DESC)
    WHERE status = 'failed';

CREATE INDEX IF NOT EXISTS idx_modules_pending_review_partial
    ON modules (id)
    WHERE status = 'pending_review';

CREATE INDEX IF NOT EXISTS idx_author_applications_pending_partial
    ON author_applications (user_id)
    WHERE status = 'pending';

RESET lock_timeout;
