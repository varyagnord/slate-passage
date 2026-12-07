ALTER TABLE module_timed_discounts
    ALTER COLUMN discount_percent DROP NOT NULL,
    ADD COLUMN fixed_unit_kopecks BIGINT CHECK (fixed_unit_kopecks > 0),
    ADD COLUMN enabled BOOLEAN NOT NULL DEFAULT true,
    ADD CONSTRAINT module_campaign_price_kind CHECK (num_nonnulls(discount_percent, fixed_unit_kopecks) = 1),
    DROP CONSTRAINT no_overlapping_module_discounts;

ALTER TABLE module_timed_discounts
    ADD CONSTRAINT no_overlapping_module_discounts EXCLUDE USING gist
    (module_id WITH =, active_period WITH &&) WHERE (enabled);

CREATE TABLE module_promo_codes (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    code TEXT NOT NULL CHECK (code ~ '^[A-Z0-9][A-Z0-9_-]{1,39}$'),
    discount_percent SMALLINT NOT NULL CHECK (discount_percent BETWEEN 1 AND 90),
    active_period TSTZRANGE NOT NULL CHECK (NOT isempty(active_period)),
    max_uses INT CHECK (max_uses > 0),
    per_buyer INT CHECK (per_buyer > 0),
    enabled BOOLEAN NOT NULL DEFAULT true,
    UNIQUE (module_id, code)
);

CREATE TABLE cloudpayments_orders (
    order_id UUID PRIMARY KEY REFERENCES orders(id) ON DELETE CASCADE,
    is_test BOOLEAN NOT NULL,
    email TEXT NOT NULL,
    promo_id UUID REFERENCES module_promo_codes(id) ON DELETE RESTRICT,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '20 minutes',
    checked_at TIMESTAMPTZ,
    checked_transaction_id TEXT,
    provider_order_id TEXT,
    payment_url TEXT,
    refunded_kopecks BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX cloudpayments_promo_reservations ON cloudpayments_orders (promo_id, is_test)
    WHERE promo_id IS NOT NULL;
CREATE INDEX order_items_entitlement ON order_items (module_id, order_id);
CREATE TABLE marketplace_seller_fiscal (
    seller_id UUID PRIMARY KEY REFERENCES users(id),
    vat_code INT,
    is_agent_sale BOOLEAN NOT NULL
);

CREATE TABLE cloudpayments_refunds (
    transaction_id TEXT PRIMARY KEY,
    order_id UUID NOT NULL REFERENCES orders(id),
    amount_kopecks BIGINT NOT NULL CHECK (amount_kopecks > 0)
);

ALTER TABLE modules ADD COLUMN activation_sku TEXT;
CREATE TABLE marketplace_activation_events (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    item_id UUID NOT NULL REFERENCES order_items(id),
    domain TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('grant', 'revoke')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    delivered_at TIMESTAMPTZ,
    UNIQUE (item_id, domain, kind)
);

CREATE TABLE module_release_files (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    release_id UUID NOT NULL REFERENCES module_releases(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    filename TEXT NOT NULL,
    file_size_bytes BIGINT NOT NULL CHECK (file_size_bytes > 0),
    sha256_hex TEXT NOT NULL CHECK (sha256_hex ~ '^[0-9a-f]{64}$'),
    UNIQUE (release_id, filename)
);

CREATE FUNCTION module_public_unit_price(module UUID, base BIGINT)
RETURNS BIGINT LANGUAGE sql STABLE AS $$
    SELECT LEAST(base, (
        SELECT COALESCE(d.fixed_unit_kopecks, base - trunc(base::numeric * d.discount_percent / 100)::bigint)
        FROM module_timed_discounts d
        WHERE d.module_id = module AND d.enabled AND d.active_period @> now()
    ))
$$;

CREATE TABLE site_news (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    author_id UUID NOT NULL REFERENCES users(id),
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    content_md TEXT NOT NULL,
    content_html TEXT NOT NULL,
    published_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX site_news_published ON site_news (published_at DESC) WHERE published_at IS NOT NULL;
