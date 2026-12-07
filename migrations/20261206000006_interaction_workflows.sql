CREATE TABLE visitor_sessions (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    user_id UUID NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE demo_orders (
    id UUID PRIMARY KEY,
    buyer_id UUID NOT NULL REFERENCES users(id),
    module_id UUID NOT NULL REFERENCES modules(id),
    module_title TEXT NOT NULL,
    quantity INT NOT NULL CHECK (quantity BETWEEN 1 AND 100),
    unit_price_kopecks BIGINT NOT NULL CHECK (unit_price_kopecks >= 0),
    discount_percent SMALLINT NOT NULL CHECK (discount_percent BETWEEN 0 AND 100),
    total_kopecks BIGINT NOT NULL CHECK (total_kopecks >= 0),
    show_receipt BOOLEAN NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_demo_orders_recent ON demo_orders (created_at DESC);
CREATE INDEX idx_public_chat_recent ON homepage_chat_messages (created_at DESC, id DESC) WHERE NOT is_deleted;
CREATE INDEX idx_direct_messages_conversation ON direct_messages (conversation_id, created_at DESC, id DESC);

INSERT INTO site_settings (key, value) VALUES
    ('community_chat_enabled', 'true'),
    ('demo_checkout_enabled', 'true'),
    ('demo_receipt_enabled', 'true')
ON CONFLICT (key) DO NOTHING;

-- Старые сообщения были сгенерированы для демонстрации переводов.
UPDATE homepage_chat_messages
SET is_deleted = true
WHERE id IN ('019af400-0000-7000-8000-000000000001', '019af400-0000-7000-8000-000000000002');
