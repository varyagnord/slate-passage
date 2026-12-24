-- Migration v29: PWA, Web Push (VAPID / RFC 8291), Unified Notification Inbox,
-- Sitewide Announcements Console & PG19 / Multi-S3 Performance Hardening

-- 1. Multi-S3 state constraint ('uploading' for atomic SKIP LOCKED claims) + PG19 covering indexes
DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'storage_object_replicas'::regclass
          AND contype = 'c'
          AND pg_get_constraintdef(oid) LIKE '%pending%synced%failed%'
    ) THEN
        EXECUTE (
            SELECT format('ALTER TABLE storage_object_replicas DROP CONSTRAINT %I', conname)
            FROM pg_constraint
            WHERE conrelid = 'storage_object_replicas'::regclass
              AND contype = 'c'
              AND pg_get_constraintdef(oid) LIKE '%pending%synced%failed%'
            LIMIT 1
        );
    END IF;
END $$;

ALTER TABLE storage_object_replicas
    ADD CONSTRAINT storage_object_replicas_state_chk
    CHECK (state IN ('pending', 'uploading', 'synced', 'failed'));

DROP INDEX IF EXISTS idx_storage_replicas_lookup;
CREATE INDEX IF NOT EXISTS idx_storage_replicas_synced_cov
    ON storage_object_replicas (object_kind, storage_key)
    INCLUDE (target_id, role, object_key, sha256_hex)
    WHERE state = 'synced';

CREATE INDEX IF NOT EXISTS idx_storage_replicas_queue_cov
    ON storage_object_replicas (next_retry_at ASC, created_at)
    INCLUDE (object_kind, object_id, storage_key, target_id, role, object_key, sha256_hex, attempts)
    WHERE state IN ('pending', 'failed');

-- 2. Singleton PWA & Web Push sitewide settings / levers
CREATE TABLE IF NOT EXISTS site_push_settings (
    id                      SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    generation              BIGINT NOT NULL DEFAULT 1,
    pwa_install_prompt      BOOLEAN NOT NULL DEFAULT TRUE,
    web_push_enabled        BOOLEAN NOT NULL DEFAULT TRUE,
    vapid_subject           TEXT NOT NULL DEFAULT 'mailto:support@miropencart.ru',
    vapid_public_key        TEXT NOT NULL DEFAULT '',
    vapid_private_pkcs8_enc BYTEA NOT NULL DEFAULT ''::bytea,
    daily_broadcast_limit   SMALLINT NOT NULL DEFAULT 3 CHECK (daily_broadcast_limit BETWEEN 1 AND 20),
    default_quiet_start     SMALLINT NOT NULL DEFAULT 22 CHECK (default_quiet_start BETWEEN 0 AND 23),
    default_quiet_end       SMALLINT NOT NULL DEFAULT 9 CHECK (default_quiet_end BETWEEN 0 AND 23),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by              UUID
);

INSERT INTO site_push_settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING;

-- 3. Per-user notification preferences (buyers & sellers unified)
CREATE TABLE IF NOT EXISTS user_notification_prefs (
    user_id                 UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    notify_orders_billing   BOOLEAN NOT NULL DEFAULT TRUE,
    notify_module_updates   BOOLEAN NOT NULL DEFAULT TRUE,
    notify_messages         BOOLEAN NOT NULL DEFAULT TRUE,
    notify_announcements    BOOLEAN NOT NULL DEFAULT TRUE,
    notify_sales            BOOLEAN NOT NULL DEFAULT TRUE,
    quiet_hours_enabled     BOOLEAN NOT NULL DEFAULT TRUE,
    quiet_start_hour        SMALLINT NOT NULL DEFAULT 22 CHECK (quiet_start_hour BETWEEN 0 AND 23),
    quiet_end_hour          SMALLINT NOT NULL DEFAULT 9 CHECK (quiet_end_hour BETWEEN 0 AND 23),
    timezone_offset_min     SMALLINT NOT NULL DEFAULT 180 CHECK (timezone_offset_min BETWEEN -720 AND 840),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 4. Browser Web Push subscriptions (RFC 8291 P-256 ECDH + auth secret)
CREATE TABLE IF NOT EXISTS web_push_subscriptions (
    id                      UUID PRIMARY KEY,
    user_id                 UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    endpoint                TEXT NOT NULL UNIQUE,
    p256dh                  TEXT NOT NULL,
    auth_secret             TEXT NOT NULL,
    platform                TEXT NOT NULL DEFAULT 'desktop'
                            CHECK (platform IN ('desktop', 'android', 'ios_pwa')),
    device_label            TEXT NOT NULL DEFAULT '',
    user_agent              TEXT NOT NULL DEFAULT '',
    fail_count              INT NOT NULL DEFAULT 0,
    last_error              TEXT NOT NULL DEFAULT '',
    last_success_at         TIMESTAMPTZ,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at              TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_push_subs_user_active_cov
    ON web_push_subscriptions (user_id, updated_at DESC)
    INCLUDE (endpoint, p256dh, auth_secret, platform, device_label)
    WHERE revoked_at IS NULL;

-- 5. Sitewide Announcements & Broadcasts (Banner + Inbox + Web Push + TG/MAX)
CREATE TABLE IF NOT EXISTS site_announcements (
    id                      UUID PRIMARY KEY,
    code                    TEXT NOT NULL UNIQUE,
    title                   TEXT NOT NULL,
    body                    TEXT NOT NULL,
    cta_label               TEXT NOT NULL DEFAULT '',
    cta_href                TEXT NOT NULL DEFAULT '',
    severity                TEXT NOT NULL DEFAULT 'info'
                            CHECK (severity IN ('info', 'warning', 'critical')),
    audience                TEXT NOT NULL DEFAULT 'all'
                            CHECK (audience IN ('all', 'buyers', 'sellers', 'subscribers')),
    channel_banner          BOOLEAN NOT NULL DEFAULT TRUE,
    channel_inbox           BOOLEAN NOT NULL DEFAULT TRUE,
    channel_push            BOOLEAN NOT NULL DEFAULT FALSE,
    channel_messenger       BOOLEAN NOT NULL DEFAULT FALSE,
    respect_quiet_hours     BOOLEAN NOT NULL DEFAULT TRUE,
    dismissible             BOOLEAN NOT NULL DEFAULT TRUE,
    priority                INT NOT NULL DEFAULT 100,
    active                  BOOLEAN NOT NULL DEFAULT FALSE,
    starts_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    ends_at                 TIMESTAMPTZ,
    inbox_dispatched_at     TIMESTAMPTZ,
    push_dispatched_at      TIMESTAMPTZ,
    impressions_count       BIGINT NOT NULL DEFAULT 0,
    dismissals_count        BIGINT NOT NULL DEFAULT 0,
    clicks_count            BIGINT NOT NULL DEFAULT 0,
    created_by              UUID,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_site_announcements_active_cov
    ON site_announcements (priority ASC, created_at DESC)
    INCLUDE (code, title, body, cta_label, cta_href, severity, audience, dismissible, starts_at, ends_at)
    WHERE active = TRUE AND channel_banner = TRUE;

-- 6. Unified In-App Notification Inbox (Bell in Header + /account/notifications)
CREATE TABLE IF NOT EXISTS user_notifications (
    id                      UUID PRIMARY KEY,
    user_id                 UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    category                TEXT NOT NULL DEFAULT 'system'
                            CHECK (category IN ('orders_billing', 'module_updates', 'messages', 'announcements', 'sales', 'system')),
    severity                TEXT NOT NULL DEFAULT 'info'
                            CHECK (severity IN ('info', 'success', 'warning', 'critical')),
    title                   TEXT NOT NULL,
    body                    TEXT NOT NULL DEFAULT '',
    href                    TEXT NOT NULL DEFAULT '',
    dedupe_key              TEXT,
    announcement_id         UUID REFERENCES site_announcements(id) ON DELETE SET NULL,
    read_at                 TIMESTAMPTZ,
    dismissed_at            TIMESTAMPTZ,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_user_notifications_dedupe
    ON user_notifications (user_id, dedupe_key)
    WHERE dedupe_key IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_user_notifications_inbox_cov
    ON user_notifications (user_id, created_at DESC, id DESC)
    INCLUDE (category, severity, title, body, href, read_at, announcement_id)
    WHERE dismissed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_user_notifications_unread
    ON user_notifications (user_id)
    WHERE read_at IS NULL AND dismissed_at IS NULL;

-- 7. Web Push Transactional Outbox (SKIP LOCKED worker queue + anti-spam daily tracking)
CREATE TABLE IF NOT EXISTS web_push_outbox (
    id                      UUID PRIMARY KEY,
    subscription_id         UUID NOT NULL REFERENCES web_push_subscriptions(id) ON DELETE CASCADE,
    user_id                 UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    announcement_id         UUID REFERENCES site_announcements(id) ON DELETE SET NULL,
    category                TEXT NOT NULL DEFAULT 'system',
    urgency                 TEXT NOT NULL DEFAULT 'normal'
                            CHECK (urgency IN ('very-low', 'low', 'normal', 'high')),
    title                   TEXT NOT NULL,
    body                    TEXT NOT NULL DEFAULT '',
    url                     TEXT NOT NULL DEFAULT '/',
    tag                     TEXT NOT NULL DEFAULT '',
    ttl_secs                INT NOT NULL DEFAULT 86400,
    is_broadcast            BOOLEAN NOT NULL DEFAULT FALSE,
    state                   TEXT NOT NULL DEFAULT 'pending'
                            CHECK (state IN ('pending', 'sending', 'sent', 'failed', 'skipped')),
    attempts                INT NOT NULL DEFAULT 0,
    next_retry_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at                 TIMESTAMPTZ,
    last_error              TEXT NOT NULL DEFAULT '',
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_web_push_outbox_queue_cov
    ON web_push_outbox (next_retry_at ASC, id)
    INCLUDE (subscription_id, user_id, category, urgency, title, body, url, tag, ttl_secs, is_broadcast, attempts)
    WHERE state IN ('pending', 'failed');

CREATE INDEX IF NOT EXISTS idx_web_push_outbox_broadcast_day
    ON web_push_outbox (user_id, sent_at DESC)
    WHERE is_broadcast = TRUE AND state = 'sent';

-- 8. Performance Index for Module Update -> Licensed Buyers Graph Queries
CREATE INDEX IF NOT EXISTS idx_order_items_module_orders_cov
    ON order_items (module_id, order_id)
    INCLUDE (seller_id);

CREATE INDEX IF NOT EXISTS idx_orders_buyer_paid_cov
    ON orders (id, buyer_id)
    WHERE status = 'paid';

CREATE INDEX IF NOT EXISTS idx_module_subs_buyer_active_cov
    ON module_subscriptions (module_id, buyer_id)
    WHERE status IN ('trialing', 'active', 'past_due');
