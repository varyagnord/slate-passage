-- Import v11: GitHub/GitLab README.md + docs/ auto-import, selective diff sync metadata,
-- and bilingual OpenCart.com (EN) linkage to Russian module cards.

ALTER TABLE module_vcs_sync
    ADD COLUMN IF NOT EXISTS sync_docs BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS docs_path TEXT NOT NULL DEFAULT 'docs',
    ADD COLUMN IF NOT EXISTS last_docs_count SMALLINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS last_docs_synced_at TIMESTAMPTZ;

CREATE TABLE IF NOT EXISTS module_external_links (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL CHECK (source_kind IN ('liveopencart', 'prodelo', 'opencartforum', 'opencartcom')),
    external_id TEXT NOT NULL,
    source_url TEXT NOT NULL DEFAULT '',
    lang TEXT NOT NULL DEFAULT 'ru' CHECK (lang IN ('ru', 'en')),
    last_synced_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, source_kind, lang)
);

CREATE INDEX IF NOT EXISTS idx_module_external_links_seller_ext
    ON module_external_links (seller_id, external_id);
