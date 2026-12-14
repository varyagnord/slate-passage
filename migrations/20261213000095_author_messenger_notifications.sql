-- 20261213000095_author_messenger_notifications.sql
-- Multi-channel author notifications (Telegram + MAX) with admin master kill-switches,
-- one-time deep-link binding codes, per-author event preferences, quiet hours, and transactional outbox.

CREATE TABLE IF NOT EXISTS author_notify_channels (
    provider        text PRIMARY KEY CHECK (provider IN ('telegram', 'max')),
    enabled         boolean NOT NULL DEFAULT true,
    bot_username    text NOT NULL DEFAULT '',
    token_cipher    bytea,
    webhook_hash    text NOT NULL DEFAULT '',
    generation      uuid NOT NULL DEFAULT uuidv7(),
    last_error      text,
    updated_at      timestamptz NOT NULL DEFAULT now()
);

INSERT INTO author_notify_channels (provider, enabled, bot_username)
VALUES
    ('telegram', true, 'miropencart_notify_bot'),
    ('max', true, 'miropencart_notify_bot')
ON CONFLICT (provider) DO NOTHING;

CREATE TABLE IF NOT EXISTS author_notification_prefs (
    seller_id            uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    telegram_enabled     boolean NOT NULL DEFAULT true,
    max_enabled          boolean NOT NULL DEFAULT true,
    telegram_chat_id     bigint,
    telegram_handle      text NOT NULL DEFAULT '',
    telegram_linked_at   timestamptz,
    max_chat_id          bigint,
    max_user_id          bigint,
    max_handle           text NOT NULL DEFAULT '',
    max_linked_at        timestamptz,
    notify_sales         boolean NOT NULL DEFAULT true,
    notify_dm            boolean NOT NULL DEFAULT true,
    notify_reviews       boolean NOT NULL DEFAULT true,
    notify_forum         boolean NOT NULL DEFAULT true,
    notify_payouts       boolean NOT NULL DEFAULT true,
    notify_moderation    boolean NOT NULL DEFAULT true,
    quiet_hours_enabled  boolean NOT NULL DEFAULT false,
    quiet_start_hour     smallint NOT NULL DEFAULT 23 CHECK (quiet_start_hour BETWEEN 0 AND 23),
    quiet_end_hour       smallint NOT NULL DEFAULT 8  CHECK (quiet_end_hour BETWEEN 0 AND 23),
    updated_at           timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS author_notify_link_codes (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    seller_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider    text NOT NULL REFERENCES author_notify_channels(provider) ON DELETE CASCADE,
    code_hash   text NOT NULL UNIQUE,
    expires_at  timestamptz NOT NULL,
    consumed_at timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_author_notify_link_active
    ON author_notify_link_codes (provider, expires_at)
    WHERE consumed_at IS NULL;

CREATE TABLE IF NOT EXISTS author_notify_outbox (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    seller_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider    text NOT NULL REFERENCES author_notify_channels(provider) ON DELETE CASCADE,
    event_kind  text NOT NULL CHECK (event_kind IN ('sale', 'dm', 'review', 'forum_topic', 'payout', 'moderation', 'test')),
    dedupe_key  text,
    title       text NOT NULL,
    body        text NOT NULL,
    target_path text NOT NULL DEFAULT '/seller/modules',
    state       text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'sent', 'failed', 'skipped')),
    attempts    integer NOT NULL DEFAULT 0,
    run_at      timestamptz NOT NULL DEFAULT now(),
    attempt_at  timestamptz,
    sent_at     timestamptz,
    last_error  text,
    created_at  timestamptz NOT NULL DEFAULT now()
);

-- Fast partial queue scan for background worker (FOR UPDATE SKIP LOCKED)
CREATE INDEX IF NOT EXISTS idx_author_notify_outbox_ready
    ON author_notify_outbox (run_at, id)
    WHERE state = 'queued';

-- Stale sending recovery index
CREATE INDEX IF NOT EXISTS idx_author_notify_outbox_sending
    ON author_notify_outbox (attempt_at)
    WHERE state = 'sending';

-- Idempotent deduplication per seller + provider + event
CREATE UNIQUE INDEX IF NOT EXISTS idx_author_notify_outbox_dedupe
    ON author_notify_outbox (seller_id, provider, dedupe_key)
    WHERE dedupe_key IS NOT NULL;

-- Admin dashboard & per-seller recent delivery feed
CREATE INDEX IF NOT EXISTS idx_author_notify_outbox_recent
    ON author_notify_outbox (created_at DESC, provider, state);

CREATE INDEX IF NOT EXISTS idx_author_notify_outbox_seller
    ON author_notify_outbox (seller_id, created_at DESC);

-- Partial indexes for linked active channels
CREATE INDEX IF NOT EXISTS idx_author_notify_prefs_tg_linked
    ON author_notification_prefs (seller_id)
    WHERE telegram_chat_id IS NOT NULL AND telegram_enabled;

CREATE INDEX IF NOT EXISTS idx_author_notify_prefs_max_linked
    ON author_notification_prefs (seller_id)
    WHERE max_chat_id IS NOT NULL AND max_enabled;
