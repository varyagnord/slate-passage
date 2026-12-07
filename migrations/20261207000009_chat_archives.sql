CREATE TABLE homepage_chat_archives (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    archived_by UUID NOT NULL REFERENCES users(id),
    archived_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    message_count BIGINT NOT NULL DEFAULT 0,
    restored_at TIMESTAMPTZ,
    restored_by UUID REFERENCES users(id)
);

ALTER TABLE homepage_chat_messages
    ADD COLUMN archive_id UUID REFERENCES homepage_chat_archives(id);
DROP INDEX idx_public_chat_recent;
CREATE INDEX idx_public_chat_recent ON homepage_chat_messages (created_at DESC, id DESC)
    WHERE NOT is_deleted AND archive_id IS NULL;
CREATE INDEX idx_homepage_chat_archive ON homepage_chat_messages (archive_id) WHERE archive_id IS NOT NULL;

CREATE TABLE homepage_chat_generation (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    generation BIGINT NOT NULL DEFAULT 0
);
INSERT INTO homepage_chat_generation DEFAULT VALUES;
