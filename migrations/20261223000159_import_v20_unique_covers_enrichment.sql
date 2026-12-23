-- Import v20: opt-in branded non-distorted 1280x720 catalog covers,
-- deterministic factual enrichment (compatibility table + author-reviewed FAQ),
-- and SEO-friendly media alt/filename metadata.

SET LOCAL lock_timeout = '3s';

ALTER TABLE import_rows
    ADD COLUMN IF NOT EXISTS generate_branded_cover boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS enrich_factual boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS branded_cover_url text;

CREATE INDEX IF NOT EXISTS idx_import_rows_branded_pending
    ON import_rows (id)
    WHERE phase = 'saved' AND generate_branded_cover AND branded_cover_url IS NULL;
