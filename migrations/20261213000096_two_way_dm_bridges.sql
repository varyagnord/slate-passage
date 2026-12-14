-- 20261213000096_two_way_dm_bridges.sql
-- Two-way Direct Message reply bridges for Telegram, MAX, and Email (both Author & Buyer),
-- channel attribution in DM history, email reply token store, transactional email outbox, and inbound deduplication.

ALTER TABLE direct_messages
    ADD COLUMN IF NOT EXISTS origin_channel text NOT NULL DEFAULT 'web'
    CHECK (origin_channel IN ('web', 'telegram', 'max', 'email'));

ALTER TABLE author_notification_prefs
    ADD COLUMN IF NOT EXISTS notify_dm_email boolean NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS allow_tg_max_reply boolean NOT NULL DEFAULT true;

ALTER TABLE users
    ADD COLUMN IF NOT EXISTS dm_email_notifications boolean NOT NULL DEFAULT true;

-- Admin master switches & configuration for Email DM notifications and reply-by-email bridge
CREATE TABLE IF NOT EXISTS dm_email_bridge_settings (
    singleton          boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    notify_enabled     boolean NOT NULL DEFAULT true,
    reply_enabled      boolean NOT NULL DEFAULT true,
    reply_address      text NOT NULL DEFAULT '',
    require_from_match boolean NOT NULL DEFAULT true,
    updated_at         timestamptz NOT NULL DEFAULT now()
);

INSERT INTO dm_email_bridge_settings (singleton, notify_enabled, reply_enabled, reply_address, require_from_match)
VALUES (true, true, true, '', true)
ON CONFLICT (singleton) DO NOTHING;

-- Maps outbound Telegram/MAX bot messages (for buyer DMs) back to the exact site conversation & message
CREATE TABLE IF NOT EXISTS author_notify_dm_bindings (
    id                  uuid PRIMARY KEY DEFAULT uuidv7(),
    provider            text NOT NULL CHECK (provider IN ('telegram', 'max')),
    external_chat_id    bigint NOT NULL,
    external_message_id text NOT NULL,
    conversation_id     uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    seller_id           uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    direct_message_id   uuid NOT NULL REFERENCES direct_messages(id) ON DELETE CASCADE,
    expires_at          timestamptz NOT NULL DEFAULT now() + interval '30 days',
    created_at          timestamptz NOT NULL DEFAULT now(),
    UNIQUE (provider, external_chat_id, external_message_id)
);

CREATE INDEX IF NOT EXISTS idx_author_notify_dm_bindings_exp
    ON author_notify_dm_bindings (expires_at);

CREATE INDEX IF NOT EXISTS idx_author_notify_dm_bindings_seller
    ON author_notify_dm_bindings (seller_id, conversation_id, created_at DESC);

-- Scoped 30-day cryptographic Reply-To subaddress tokens for buyer & seller email replies
CREATE TABLE IF NOT EXISTS dm_email_reply_tokens (
    id               uuid PRIMARY KEY DEFAULT uuidv7(),
    token_hash       text NOT NULL UNIQUE,
    conversation_id  uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    participant_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    participant_role text NOT NULL CHECK (participant_role IN ('buyer', 'seller')),
    expires_at       timestamptz NOT NULL DEFAULT now() + interval '30 days',
    last_used_at     timestamptz,
    created_at       timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_dm_email_reply_tokens_exp
    ON dm_email_reply_tokens (expires_at);

-- Transactional outbox for DM email notifications (to buyers and sellers)
CREATE TABLE IF NOT EXISTS dm_email_outbox (
    id                uuid PRIMARY KEY DEFAULT uuidv7(),
    conversation_id   uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    direct_message_id uuid NOT NULL REFERENCES direct_messages(id) ON DELETE CASCADE,
    recipient_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    recipient_role    text NOT NULL CHECK (recipient_role IN ('buyer', 'seller')),
    module_title      text NOT NULL,
    sender_name       text NOT NULL,
    message_excerpt   text NOT NULL,
    lang              text NOT NULL DEFAULT 'ru',
    state             text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'sent', 'failed', 'skipped')),
    attempts          integer NOT NULL DEFAULT 0,
    run_at            timestamptz NOT NULL DEFAULT now(),
    attempt_at        timestamptz,
    sent_at           timestamptz,
    last_error        text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    UNIQUE (recipient_id, direct_message_id)
);

CREATE INDEX IF NOT EXISTS idx_dm_email_outbox_ready
    ON dm_email_outbox (run_at, id)
    WHERE state = 'queued';

CREATE INDEX IF NOT EXISTS idx_dm_email_outbox_recent
    ON dm_email_outbox (created_at DESC, state);

-- Idempotent log for inbound replies coming from Telegram, MAX, and Email
CREATE TABLE IF NOT EXISTS dm_bridge_inbound_events (
    id                uuid PRIMARY KEY DEFAULT uuidv7(),
    channel           text NOT NULL CHECK (channel IN ('telegram', 'max', 'email')),
    external_event_id text NOT NULL,
    conversation_id   uuid REFERENCES conversations(id) ON DELETE SET NULL,
    direct_message_id uuid REFERENCES direct_messages(id) ON DELETE SET NULL,
    participant_id    uuid REFERENCES users(id) ON DELETE SET NULL,
    status            text NOT NULL CHECK (status IN ('delivered', 'rejected', 'duplicate')),
    detail            text NOT NULL DEFAULT '',
    created_at        timestamptz NOT NULL DEFAULT now(),
    UNIQUE (channel, external_event_id)
);

CREATE INDEX IF NOT EXISTS idx_dm_bridge_inbound_recent
    ON dm_bridge_inbound_events (created_at DESC);
