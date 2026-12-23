-- Audit v6 (Git Sync 2026-12-22): Covering & Partial Indexes for Specs, Transfers, and Live Catalog Preview
SET LOCAL lock_timeout = '3s';

-- 1. Index-Only Scan for specs::options() & live_catalog CMS/PHP dictionary loading
CREATE INDEX IF NOT EXISTS idx_spec_options_group_cover
    ON spec_options (group_id, id)
    INCLUDE (label, code);

-- 2. Covering index for seller module lookup in transfers::next() similarity & slug/title matching
CREATE INDEX IF NOT EXISTS idx_modules_seller_id_cover
    ON modules (seller_id, id DESC)
    INCLUDE (title, slug);

-- 3. Partial index for admin /admin/transfers desk (excludes revoked rows, pre-orders pending first)
CREATE INDEX IF NOT EXISTS idx_import_sources_active_desk
    ON import_sources ((phase = 'pending') DESC, created ASC)
    WHERE phase <> 'revoked';

-- 4. Covering index for seller import_sources history list
CREATE INDEX IF NOT EXISTS idx_import_sources_seller_created
    ON import_sources (seller, created DESC)
    INCLUDE (address, phase, proved_at, expires, challenge);
