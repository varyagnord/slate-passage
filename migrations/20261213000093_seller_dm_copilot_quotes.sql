-- Seller DM Copilot & Visual Message Quoting
-- 1) Optional quote reference + excerpt on direct_messages (cross-thread ownership validated in app transaction)
-- 2) Per-seller editable quick-reply / diagnostic request templates (3 pre-filled slots)

ALTER TABLE direct_messages
    ADD COLUMN IF NOT EXISTS reply_to_message_id UUID REFERENCES direct_messages(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS quoted_excerpt TEXT;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'direct_messages_quoted_excerpt_len'
    ) THEN
        ALTER TABLE direct_messages
            ADD CONSTRAINT direct_messages_quoted_excerpt_len
            CHECK (quoted_excerpt IS NULL OR char_length(quoted_excerpt) <= 400);
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS idx_direct_messages_reply_to
    ON direct_messages (reply_to_message_id)
    WHERE reply_to_message_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS seller_reply_templates (
    seller_id  UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    slot       SMALLINT NOT NULL CHECK (slot BETWEEN 1 AND 3),
    label      TEXT NOT NULL CHECK (char_length(trim(label)) BETWEEN 2 AND 48),
    body       TEXT NOT NULL CHECK (char_length(trim(body)) BETWEEN 5 AND 1500),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (seller_id, slot)
);
