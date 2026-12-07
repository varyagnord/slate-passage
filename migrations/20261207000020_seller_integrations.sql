ALTER TABLE modules ADD COLUMN edit_revision bigint NOT NULL DEFAULT 1;
CREATE FUNCTION bump_module_edit_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.edit_revision = OLD.edit_revision + 1;
    RETURN NEW;
END
$$;
CREATE TRIGGER module_edit_revision BEFORE UPDATE OF title, short_summary, description_html,
    category_id, price_kopecks, cover_url, gallery_media, status, current_version, changelog_md ON modules
FOR EACH ROW EXECUTE FUNCTION bump_module_edit_revision();

ALTER TABLE order_items ADD COLUMN license_domains jsonb NOT NULL DEFAULT '[]'::jsonb;

CREATE TABLE seller_module_integrations (
    module_id uuid PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
    endpoint text NOT NULL DEFAULT '',
    endpoint_generation uuid NOT NULL DEFAULT uuidv7(),
    enabled boolean NOT NULL DEFAULT false,
    secret_ciphertext bytea,
    previous_secret bytea,
    previous_secret_until timestamptz,
    send_amounts boolean NOT NULL DEFAULT true,
    send_domains boolean NOT NULL DEFAULT true,
    collect_domains boolean NOT NULL DEFAULT false,
    collect_test_domains boolean NOT NULL DEFAULT false,
    reply_template text NOT NULL DEFAULT '' CHECK (length(reply_template) <= 1500),
    reply_lang text NOT NULL DEFAULT 'ru',
    CHECK (NOT collect_test_domains OR collect_domains),
    CHECK (NOT enabled OR (endpoint <> '' AND secret_ciphertext IS NOT NULL))
);

CREATE TABLE seller_webhook_deliveries (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id uuid NOT NULL REFERENCES users(id),
    item_id uuid REFERENCES order_items(id) ON DELETE CASCADE,
    event_type text NOT NULL CHECK (event_type IN ('order.paid','order.refunded','webhook.test')),
    event_key text NOT NULL,
    endpoint_generation uuid NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT now(),
    payload jsonb NOT NULL,
    status text NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued','leased','delivered','failed','cancelled')),
    attempts integer NOT NULL DEFAULT 0,
    attempts_since_retry integer NOT NULL DEFAULT 0,
    next_attempt timestamptz NOT NULL DEFAULT now(),
    lease_until timestamptz,
    finished_at timestamptz,
    UNIQUE (module_id,event_key)
);
CREATE INDEX seller_webhook_queue ON seller_webhook_deliveries(next_attempt,id)
    WHERE status IN ('queued','leased');
CREATE INDEX seller_webhook_journal ON seller_webhook_deliveries(module_id,occurred_at DESC);
CREATE TABLE seller_webhook_attempts (
    delivery_id uuid NOT NULL REFERENCES seller_webhook_deliveries(id) ON DELETE CASCADE,
    attempt integer NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    http_status integer,
    result text NOT NULL DEFAULT 'in_progress',
    PRIMARY KEY (delivery_id,attempt)
);

CREATE TABLE seller_api_tokens (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    seller_id uuid NOT NULL REFERENCES users(id),
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 80),
    key_hash bytea NOT NULL UNIQUE CHECK (octet_length(key_hash)=32),
    allow_edit boolean NOT NULL,
    allow_releases boolean NOT NULL,
    allow_messages boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now()+interval '180 days',
    revoked_at timestamptz
);
CREATE INDEX seller_api_tokens_module ON seller_api_tokens(module_id,seller_id);
CREATE TABLE seller_api_actions (
    token_id uuid NOT NULL REFERENCES seller_api_tokens(id) ON DELETE CASCADE,
    operation text NOT NULL,
    request_key text NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash)=32),
    result jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (token_id,operation,request_key)
);
CREATE TABLE seller_purchase_messages (
    item_id uuid NOT NULL REFERENCES order_items(id) ON DELETE CASCADE,
    sender_id uuid NOT NULL REFERENCES users(id),
    message_key text NOT NULL,
    message_id uuid NOT NULL,
    PRIMARY KEY (item_id,message_key)
);
