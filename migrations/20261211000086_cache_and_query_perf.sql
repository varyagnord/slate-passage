-- Query & cache-miss acceleration indexes for PostgreSQL 19 (4 GB RAM VPS).
-- Covering index for public_locale_texts so revision checks use Index-Only Scans.
CREATE INDEX IF NOT EXISTS idx_public_locale_texts_lookup
    ON public_locale_texts (on_docs, path, lang)
    INCLUDE (revision);

-- Fast Home & Catalog listing for published modules ordered by newest first.
CREATE INDEX IF NOT EXISTS idx_modules_published_created
    ON modules (created_at DESC, slug)
    WHERE status = 'published';

CREATE INDEX IF NOT EXISTS idx_modules_published_featured_created
    ON modules (created_at DESC, slug)
    WHERE status = 'published' AND is_featured;

-- Instant module_detail lookup on slug for publicly reachable statuses.
CREATE INDEX IF NOT EXISTS idx_modules_public_slug
    ON modules (slug)
    WHERE status = 'published' OR (status = 'archived' AND public_archive);

-- Fast sorted reviews per module without re-sorting on every cache miss.
CREATE INDEX IF NOT EXISTS idx_module_reviews_module_created
    ON module_reviews (module_id, created_at DESC, id DESC);

-- Fast first_docs_chapter() lookup without scanning unpublished pages.
CREATE INDEX IF NOT EXISTS idx_module_docs_pages_published_sort
    ON module_docs_pages (module_id, sort_order, slug)
    WHERE is_published;

-- Fast module_public_unit_price() lookup on active timed discounts.
CREATE INDEX IF NOT EXISTS idx_module_timed_discounts_enabled_module
    ON module_timed_discounts (module_id)
    WHERE enabled;

-- Fast phrase matching join by module_id in catalog_search_matches().
CREATE INDEX IF NOT EXISTS idx_catalog_search_phrases_module
    ON catalog_search_phrases (module_id);
