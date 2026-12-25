CREATE TABLE IF NOT EXISTS module_compatibility_evidence (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id       UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    cms_family      TEXT NOT NULL CHECK (cms_family IN ('opencart', 'ocstore')),
    cms_version     TEXT NOT NULL CHECK (char_length(cms_version) BETWEEN 3 AND 24),
    php_version     TEXT NOT NULL CHECK (char_length(php_version) BETWEEN 3 AND 16),
    status          TEXT NOT NULL CHECK (status IN ('verified', 'declared', 'untested', 'conflict')),
    evidence_kind   TEXT NOT NULL CHECK (evidence_kind IN ('lab_sandbox', 'author_declaration', 'buyer_report', 'staff_audit')),
    archive_sha256  TEXT NOT NULL DEFAULT '' CHECK (char_length(archive_sha256) <= 64),
    protocol_notes  TEXT NOT NULL DEFAULT '' CHECK (char_length(protocol_notes) <= 500),
    tested_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, cms_family, cms_version, php_version)
);

CREATE INDEX IF NOT EXISTS idx_compat_evidence_lookup
    ON module_compatibility_evidence (module_id, cms_family, cms_version, php_version)
    INCLUDE (status, evidence_kind, archive_sha256, tested_at);
