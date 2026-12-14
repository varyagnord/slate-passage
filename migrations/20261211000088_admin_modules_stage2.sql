-- Stage 2 (+ Stage 3 scanner & SLA foundation):
-- Individual module commission enforcement, release quarantine/rollback,
-- price anomaly tracking, trust-tier auto-quarantine, bulk governance, and review moderation.

-- 1. Release governance & Stage 3 security scanner readiness on module_releases.
ALTER TABLE module_releases
    ADD COLUMN IF NOT EXISTS release_status TEXT NOT NULL DEFAULT 'approved'
        CHECK (release_status IN ('approved', 'quarantined', 'revoked')),
    ADD COLUMN IF NOT EXISTS quarantine_reason TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS reviewed_by UUID REFERENCES users(id),
    ADD COLUMN IF NOT EXISTS reviewed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS security_scan_status TEXT NOT NULL DEFAULT 'pending'
        CHECK (security_scan_status IN ('pending', 'clean', 'warning', 'blocked')),
    ADD COLUMN IF NOT EXISTS security_scanned_at TIMESTAMPTZ;

-- 2. Price anomaly history & Stage 3 SLA timer on modules.
ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS previous_price_kopecks BIGINT
        CHECK (previous_price_kopecks IS NULL OR previous_price_kopecks >= 0),
    ADD COLUMN IF NOT EXISTS price_changed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS sla_submitted_at TIMESTAMPTZ;

UPDATE modules
SET sla_submitted_at = updated_at
WHERE status = 'pending_review' AND sla_submitted_at IS NULL;

-- 3. Expand immutable audit log action allowlist for Stage 2 + Stage 3 governance events.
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
        'scan_result'
    ));

-- 4. Indexes for instant anomaly queue, quarantined release checks, and SLA sorting.
CREATE INDEX IF NOT EXISTS idx_module_releases_module_status
    ON module_releases (module_id, release_status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_module_releases_quarantined
    ON module_releases (created_at DESC)
    WHERE release_status = 'quarantined';

CREATE INDEX IF NOT EXISTS idx_modules_price_changed
    ON modules (price_changed_at DESC)
    WHERE price_changed_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_modules_pending_sla
    ON modules (sla_submitted_at ASC)
    WHERE status = 'pending_review';
