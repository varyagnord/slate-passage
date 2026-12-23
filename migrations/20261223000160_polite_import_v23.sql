-- Patch v23: Polite import HTTP conditional cache (ETag / Last-Modified / 304),
-- resumable scan checkpoints, and remote media deduplication cache.

CREATE TABLE IF NOT EXISTS import_page_cache (
    url           text PRIMARY KEY,
    host          text NOT NULL,
    etag          text,
    last_modified text,
    content_hash  text NOT NULL DEFAULT '',
    parsed_card   jsonb,
    status_code   smallint NOT NULL DEFAULT 200,
    fetched_at    timestamptz NOT NULL DEFAULT now(),
    expires_at    timestamptz NOT NULL DEFAULT (now() + interval '24 hours'),
    CONSTRAINT import_page_cache_url_len CHECK (char_length(url) <= 600),
    CONSTRAINT import_page_cache_host_len CHECK (char_length(host) <= 200)
);

CREATE INDEX IF NOT EXISTS idx_import_page_cache_host_expires
    ON import_page_cache (host, expires_at DESC);

CREATE TABLE IF NOT EXISTS import_scan_checkpoints (
    seller_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source_id       uuid NOT NULL REFERENCES import_sources(id) ON DELETE CASCADE,
    mode            text NOT NULL DEFAULT 'careful',
    status          text NOT NULL DEFAULT 'running',
    discovered_urls jsonb NOT NULL DEFAULT '[]'::jsonb,
    parsed_modules  jsonb NOT NULL DEFAULT '[]'::jsonb,
    error_details   jsonb NOT NULL DEFAULT '[]'::jsonb,
    pages_scanned   smallint NOT NULL DEFAULT 0,
    next_index      integer NOT NULL DEFAULT 0,
    truncated       boolean NOT NULL DEFAULT false,
    pause_reason    text NOT NULL DEFAULT '',
    retry_after_at  timestamptz,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (seller_id, source_id),
    CONSTRAINT import_scan_checkpoints_mode_chk CHECK (mode IN ('quick', 'careful')),
    CONSTRAINT import_scan_checkpoints_status_chk CHECK (status IN ('running', 'paused_rate_limit', 'paused_user', 'done'))
);

CREATE INDEX IF NOT EXISTS idx_import_scan_checkpoints_updated
    ON import_scan_checkpoints (updated_at DESC);

CREATE TABLE IF NOT EXISTS import_media_cache (
    dedupe_key     text PRIMARY KEY,
    source_url     text NOT NULL,
    stored_url     text NOT NULL,
    etag           text,
    last_modified  text,
    fetched_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT import_media_cache_key_len CHECK (char_length(dedupe_key) <= 600)
);

CREATE INDEX IF NOT EXISTS idx_import_media_cache_fetched
    ON import_media_cache (fetched_at DESC);
