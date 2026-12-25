-- Transfer v34: opt-in 2-pass AI SEO rewrite + dual verification (deterministic fact-checker + AI auditor)
-- Stores reversible original snapshot and structured audit report on import_rows.

SET LOCAL lock_timeout = '3s';

ALTER TABLE import_rows
    ADD COLUMN IF NOT EXISTS ai_seo_rewrite boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS ai_seo_status text NOT NULL DEFAULT 'skipped',
    ADD COLUMN IF NOT EXISTS ai_seo_report jsonb,
    ADD COLUMN IF NOT EXISTS seo_original_snapshot jsonb;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'import_rows_ai_seo_status_check'
    ) THEN
        ALTER TABLE import_rows
            ADD CONSTRAINT import_rows_ai_seo_status_check
            CHECK (ai_seo_status IN ('skipped', 'queued', 'applied', 'needs_review', 'reverted', 'failed'));
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_import_rows_ai_seo_pending
    ON import_rows (id)
    WHERE phase = 'saved' AND ai_seo_rewrite AND ai_seo_status = 'queued';
