-- Release v45: Admin-managed sealed WATERMARK_MASTER_KEY vault, key history,
-- platform-wide paid-module watermarking defaults, and global forensic inspection indexes.

CREATE TABLE IF NOT EXISTS site_watermark_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    active_key_enc BYTEA NULL,
    active_key_fingerprint TEXT NOT NULL DEFAULT '',
    key_generation INT NOT NULL DEFAULT 0,
    enforce_all_paid BOOLEAN NOT NULL DEFAULT FALSE,
    default_new_modules BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by UUID NULL
);

INSERT INTO site_watermark_settings (id) VALUES (1)
ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS site_watermark_key_history (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    generation INT NOT NULL,
    key_enc BYTEA NOT NULL,
    key_fingerprint TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by UUID NULL
);

CREATE INDEX IF NOT EXISTS idx_watermark_key_history_gen
    ON site_watermark_key_history (generation DESC, created_at DESC);

-- Allow global admin forensic checks even when an uploaded archive has no matching module
ALTER TABLE archive_forensic_checks
    ALTER COLUMN module_id DROP NOT NULL;

CREATE INDEX IF NOT EXISTS idx_forensic_checks_module_created
    ON archive_forensic_checks (module_id, created_at DESC)
    WHERE module_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_forensic_checks_created
    ON archive_forensic_checks (created_at DESC);
