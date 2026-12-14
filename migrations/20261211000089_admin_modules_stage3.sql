-- Stage 3: Automated ZIP/OCMOD Security Scanner & Moderation SLA Monitoring.

-- 1. Detailed immutable scan reports per uploaded module release.
CREATE TABLE IF NOT EXISTS module_release_scans (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    release_id UUID NOT NULL REFERENCES module_releases(id) ON DELETE CASCADE,
    release_file_id UUID REFERENCES module_release_files(id) ON DELETE SET NULL,
    scanner_version TEXT NOT NULL DEFAULT 'ocmod-sec-v1',
    status TEXT NOT NULL CHECK (status IN ('clean', 'warning', 'blocked')),
    package_format TEXT NOT NULL DEFAULT 'unknown'
        CHECK (package_format IN ('oc4_extension', 'ocmod_archive', 'php_archive', 'unknown')),
    entry_count INT NOT NULL DEFAULT 0 CHECK (entry_count >= 0),
    php_file_count INT NOT NULL DEFAULT 0 CHECK (php_file_count >= 0),
    xml_file_count INT NOT NULL DEFAULT 0 CHECK (xml_file_count >= 0),
    total_uncompressed_bytes BIGINT NOT NULL DEFAULT 0 CHECK (total_uncompressed_bytes >= 0),
    critical_count INT NOT NULL DEFAULT 0 CHECK (critical_count >= 0),
    warning_count INT NOT NULL DEFAULT 0 CHECK (warning_count >= 0),
    info_count INT NOT NULL DEFAULT 0 CHECK (info_count >= 0),
    ocmod_summary JSONB NOT NULL DEFAULT '{}'::jsonb,
    findings JSONB NOT NULL DEFAULT '[]'::jsonb,
    duration_ms INT NOT NULL DEFAULT 0 CHECK (duration_ms >= 0),
    auto_quarantined BOOLEAN NOT NULL DEFAULT false,
    triggered_by UUID REFERENCES users(id),
    scanned_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_module_release_scans_release_latest
    ON module_release_scans (release_id, scanned_at DESC);

CREATE INDEX IF NOT EXISTS idx_module_releases_scan_pending
    ON module_releases (created_at ASC)
    WHERE security_scan_status = 'pending';

CREATE INDEX IF NOT EXISTS idx_module_releases_scan_alerts
    ON module_releases (security_scanned_at DESC)
    WHERE security_scan_status IN ('warning', 'blocked');

-- 2. SLA clock automation trigger on modules so every entry into pending_review starts the SLA timer.
ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS sla_breached_notified_at TIMESTAMPTZ;

CREATE OR REPLACE FUNCTION trg_modules_sla_clock_fn()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.status = 'pending_review' AND NEW.sla_submitted_at IS NULL THEN
            NEW.sla_submitted_at := now();
        END IF;
        RETURN NEW;
    END IF;

    IF NEW.status = 'pending_review' AND OLD.status IS DISTINCT FROM 'pending_review' THEN
        NEW.sla_submitted_at := now();
        NEW.sla_breached_notified_at := NULL;
    ELSIF NEW.status <> 'pending_review' AND OLD.status = 'pending_review' THEN
        NEW.sla_submitted_at := NULL;
        NEW.sla_breached_notified_at := NULL;
    END IF;

    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_modules_sla_clock ON modules;
CREATE TRIGGER trg_modules_sla_clock
    BEFORE INSERT OR UPDATE OF status ON modules
    FOR EACH ROW
    EXECUTE FUNCTION trg_modules_sla_clock_fn();

-- Backfill any pending_review rows missing sla_submitted_at.
UPDATE modules
SET sla_submitted_at = updated_at
WHERE status = 'pending_review' AND sla_submitted_at IS NULL;

-- 3. Default SLA & automated scanner policy in site_settings.
INSERT INTO site_settings (key, value)
VALUES (
    'module_moderation_sla',
    '{"target_hours": 24, "warn_hours": 16, "auto_quarantine_critical": true}'::jsonb
)
ON CONFLICT (key) DO NOTHING;

-- 4. Allow 'sla_settings' in immutable admin_module_audit_log if needed alongside 'scan_result'.
ALTER TABLE admin_module_audit_log
    DROP CONSTRAINT IF EXISTS admin_module_audit_log_action_check;

ALTER TABLE admin_module_audit_log
    ADD CONSTRAINT admin_module_audit_log_action_check CHECK (action IN (
        'approve',
        'request_changes',
        'reject',
        'suspend_soft',
        'suspend_hard',
        'restore',
        'merchandising',
        'edit_content',
        'edit_gallery',
        'edit_pricing_rules',
        'upload_release',
        'commission_change',
        'transfer_owner',
        'rollback_release',
        'quarantine_release',
        'approve_release',
        'revoke_release',
        'trust_tier_change',
        'bulk_moderate',
        'delete_review',
        'scan_result',
        'sla_settings'
    ));
