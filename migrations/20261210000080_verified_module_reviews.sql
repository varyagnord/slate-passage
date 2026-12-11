ALTER TABLE module_reviews
    ADD COLUMN IF NOT EXISTS reviewed_version text,
    ADD COLUMN IF NOT EXISTS reviewed_free boolean NOT NULL DEFAULT false;
ALTER TABLE buyer_free_modules ADD COLUMN IF NOT EXISTS last_version text;
ALTER TABLE order_items ADD COLUMN IF NOT EXISTS last_downloaded_version text;
