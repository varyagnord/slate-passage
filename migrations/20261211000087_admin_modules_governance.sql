-- Stage 1 (+ Stage 2/3 foundation): Enterprise Admin Governance for Authors' Modules.
-- Granular RBAC permissions, moderation metadata, two-level kill-switch, immutable audit log, and outbox notifications.

INSERT INTO permissions (code, description) VALUES
    ('modules.read', 'Просмотр каталога всех модулей и журнала модерации'),
    ('modules.moderate', 'Одобрение, возврат на доработку и снятие модулей'),
    ('modules.edit_any', 'Редактирование карточек, категорий и витрины любых авторов'),
    ('modules.pricing', 'Управление индивидуальной комиссией и финансовым контролем модулей'),
    ('modules.transfer', 'Перенос прав на модуль другому автору')
ON CONFLICT (code) DO UPDATE SET description = EXCLUDED.description;

INSERT INTO role_permissions (role_code, permission_code) VALUES
    ('superadmin', 'modules.read'),
    ('superadmin', 'modules.moderate'),
    ('superadmin', 'modules.edit_any'),
    ('superadmin', 'modules.pricing'),
    ('superadmin', 'modules.transfer')
ON CONFLICT DO NOTHING;

-- Governance & merchandising fields on modules (forward-compatible with Stage 2 & Stage 3).
ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS moderation_reason_code TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS moderation_note TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS moderated_by UUID REFERENCES users(id),
    ADD COLUMN IF NOT EXISTS moderated_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS suspended_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS keep_buyer_downloads BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS featured_rank INT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS admin_badge TEXT NOT NULL DEFAULT ''
        CHECK (admin_badge IN ('', 'verified', 'editors_choice', 'partner')),
    ADD COLUMN IF NOT EXISTS custom_commission_bps SMALLINT
        CHECK (custom_commission_bps IS NULL OR (custom_commission_bps >= 0 AND custom_commission_bps <= 5000));

-- Seller trust tier foundation for Stage 2 (auto-publish updates for trusted authors vs release quarantine).
ALTER TABLE users
    ADD COLUMN IF NOT EXISTS seller_trust_tier TEXT NOT NULL DEFAULT 'standard'
        CHECK (seller_trust_tier IN ('standard', 'trusted', 'probation', 'suspended'));

-- Immutable audit trail & transactional email outbox for all admin module actions.
CREATE TABLE IF NOT EXISTS admin_module_audit_log (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    actor_id UUID NOT NULL REFERENCES users(id),
    action TEXT NOT NULL CHECK (action IN (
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
        'scan_result'
    )),
    reason_code TEXT NOT NULL DEFAULT '',
    reason_text TEXT NOT NULL DEFAULT '',
    before_state JSONB NOT NULL DEFAULT '{}'::jsonb,
    after_state JSONB NOT NULL DEFAULT '{}'::jsonb,
    notify_author BOOLEAN NOT NULL DEFAULT false,
    mail_due TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Indexes for sub-2ms Saved Views queues, audit log pagination, and SKIP LOCKED notification worker.
CREATE INDEX IF NOT EXISTS idx_modules_admin_status_updated
    ON modules (status, updated_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_modules_admin_seller_updated
    ON modules (seller_id, updated_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_modules_admin_featured_rank
    ON modules (is_featured, featured_rank DESC, updated_at DESC)
    WHERE is_featured;

CREATE INDEX IF NOT EXISTS idx_admin_module_audit_module_created
    ON admin_module_audit_log (module_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_admin_module_audit_mail_due
    ON admin_module_audit_log (mail_due)
    WHERE mail_due IS NOT NULL;
