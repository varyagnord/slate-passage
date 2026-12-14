-- =============================================================================
-- Миграция 000099: Индексы и таблицы для HTMX 4.0.2 + WebSockets Real-Time UX
-- (read_at в ЛС, чат комнаты сделки Биржи, PG19 partial/covering индексы, O(1) counters)
-- =============================================================================

-- 1. Точное время прочтения сообщений в ЛС (для статуса «Прочитано» в реальном времени)
ALTER TABLE direct_messages
    ADD COLUMN IF NOT EXISTS read_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_direct_messages_unread_conv
    ON direct_messages (conversation_id, sender_id, created_at DESC)
    INCLUDE (id, origin_channel)
    WHERE NOT is_read;

-- 2. Чат внутри безопасной эскроу-сделки Биржи (Deal Room Live Chat)
CREATE TABLE IF NOT EXISTS exchange_deal_messages (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    deal_id              UUID NOT NULL REFERENCES exchange_deals(id) ON DELETE CASCADE,
    sender_id            UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    milestone_id         UUID REFERENCES exchange_milestones(id) ON DELETE SET NULL,
    body                 TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2000),
    contact_leak_flagged BOOLEAN NOT NULL DEFAULT false,
    origin_channel       TEXT NOT NULL DEFAULT 'web'
                             CHECK (origin_channel IN ('web', 'telegram', 'max', 'email')),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_exchange_deal_messages_deal_created
    ON exchange_deal_messages (deal_id, created_at ASC, id ASC)
    INCLUDE (sender_id, milestone_id, contact_leak_flagged, origin_channel);

-- 3. Покрывающие индексы для WebSocket catch-up, форума и быстрой вставки docs-сниппетов
CREATE INDEX IF NOT EXISTS idx_forum_posts_topic_chronological_cover
    ON forum_posts (topic_id, created_at ASC, id ASC)
    INCLUDE (author_id, is_solution, is_ai_helper, votes_count)
    WHERE NOT hidden;

CREATE INDEX IF NOT EXISTS idx_forum_notifications_unread_user
    ON forum_notifications (user_id, created_at DESC)
    INCLUDE (id, topic_id, kind, target_path)
    WHERE read_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_exchange_deals_active_buyer
    ON exchange_deals (buyer_id, updated_at DESC)
    INCLUDE (id, status, payment_hold_status)
    WHERE status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'disputed');

CREATE INDEX IF NOT EXISTS idx_exchange_deals_active_executor
    ON exchange_deals (executor_id, updated_at DESC)
    INCLUDE (id, status, payment_hold_status)
    WHERE status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'disputed');

CREATE INDEX IF NOT EXISTS idx_module_docs_pages_module_pub_cover
    ON module_docs_pages (module_id, sort_order ASC, id ASC)
    INCLUDE (slug, title)
    WHERE is_published;

-- 4. Единый single-roundtrip счётчик непрочитанного и активных сделок (без JIT)
CREATE OR REPLACE FUNCTION user_unread_counters(uid uuid)
RETURNS TABLE(
    dm_unread       bigint,
    forum_unread    bigint,
    exchange_active bigint
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
SELECT
    (
        SELECT count(*)::bigint
        FROM direct_messages dm
        JOIN conversations c ON c.id = dm.conversation_id
        WHERE (c.buyer_id = uid OR c.seller_id = uid)
          AND dm.sender_id <> uid
          AND NOT dm.is_read
    ) AS dm_unread,
    (
        SELECT count(*)::bigint
        FROM forum_notifications fn
        WHERE fn.user_id = uid
          AND fn.read_at IS NULL
    ) AS forum_unread,
    (
        SELECT count(*)::bigint
        FROM exchange_deals ed
        WHERE (ed.buyer_id = uid OR ed.executor_id = uid)
          AND ed.status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'disputed')
    ) AS exchange_active;
$$;
