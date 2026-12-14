-- Audit v5: PostgreSQL 19 covering, expression, partial, and GIN trigram indexes
-- All indexes verified non-duplicate against migrations 000001..000101.

-- 1. Expression covering index for /integrations/{slug} hub profile lookup & hub sidebar grouping
CREATE INDEX IF NOT EXISTS idx_module_match_profiles_slug
    ON module_match_profiles (seo_transliterate_slug(integration, task))
    INCLUDE (integration, task);

-- 2. Covering index for DISTINCT ON (embed_url) ORDER BY embed_url, refresh_at DESC in catalog::enrich_videos
CREATE INDEX IF NOT EXISTS idx_module_video_metadata_embed_refresh
    ON module_video_metadata (embed_url, refresh_at DESC)
    INCLUDE (title, thumbnail, aspect_ratio, published_on, description);

-- 3. Covering index for module_alternatives successor/pin lookups on archived & published module pages
CREATE INDEX IF NOT EXISTS idx_module_alternatives_source_decision
    ON module_alternatives (source_id, decision, target_id)
    INCLUDE (explanation);

-- 4. Partial covering index for verified archive comparisons in alternatives::matches
CREATE INDEX IF NOT EXISTS idx_archive_comparisons_verified_source
    ON archive_comparisons (source_id, position, target_id)
    INCLUDE (src_revision, dst_revision, old_quote, new_quote)
    WHERE verified;

-- 5. Covering index for pending relation proposals in alternatives::editor
CREATE INDEX IF NOT EXISTS idx_module_relation_proposals_source
    ON module_relation_proposals (source, kind, target)
    INCLUDE (note);

-- 6. Reverse-direction covering index on staff_conversation_reads for conversation-driven inbox & unread scans
CREATE INDEX IF NOT EXISTS idx_staff_conversation_reads_conv
    ON staff_conversation_reads (conversation_id, staff_id)
    INCLUDE (message_id);

-- 7. Covering & time-ordered indexes on module_file_issues for seller/admin activity reports
CREATE INDEX IF NOT EXISTS idx_module_file_issues_seller_time
    ON module_file_issues (seller_id, occurred_at DESC)
    INCLUDE (module_id, version, label, free);

CREATE INDEX IF NOT EXISTS idx_module_file_issues_module_time
    ON module_file_issues (module_id, occurred_at DESC);

-- 8. Partial covering index for latest IndexNow error lookup in admin::search_settings
CREATE INDEX IF NOT EXISTS idx_public_indexnow_jobs_last_error
    ON public_indexnow_jobs (due_at DESC)
    INCLUDE (last_error)
    WHERE last_error IS NOT NULL;

-- 9. GIN pg_trgm indexes accelerating LIKE substring filtering in admin::agreements_consents
CREATE INDEX IF NOT EXISTS idx_user_consents_doc_type_trgm
    ON user_consents USING gin (lower(doc_type) gin_trgm_ops);

CREATE INDEX IF NOT EXISTS idx_user_consents_doc_version_trgm
    ON user_consents USING gin (lower(doc_version) gin_trgm_ops);

-- 10. Partial index for active open / in_progress support tickets queue
CREATE INDEX IF NOT EXISTS idx_support_tickets_open_recent
    ON support_tickets (status, created_at DESC)
    WHERE status IN ('open', 'in_progress');

-- Refresh planner statistics so PostgreSQL 19 immediately adopts the new indexes
ANALYZE module_match_profiles;
ANALYZE module_video_metadata;
ANALYZE module_alternatives;
ANALYZE archive_comparisons;
ANALYZE module_relation_proposals;
ANALYZE staff_conversation_reads;
ANALYZE module_file_issues;
ANALYZE public_indexnow_jobs;
ANALYZE user_consents;
ANALYZE support_tickets;
