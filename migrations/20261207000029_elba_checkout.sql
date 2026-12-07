ALTER TABLE orders DROP CONSTRAINT orders_provider_check;
ALTER TABLE orders ADD CONSTRAINT orders_provider_check
    CHECK (provider IN ('cloudpayments','yookassa','free','bank_invoice'));

CREATE TABLE elba_settings (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    config jsonb NOT NULL,
    secret_ciphertext bytea NOT NULL,
    checked_at timestamptz NOT NULL DEFAULT now(),
    last_sync_at timestamptz,
    last_sync_error text,
    news_offset bigint NOT NULL DEFAULT 0
);

CREATE TABLE elba_module_profiles (
    module_id uuid PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
    vat text NOT NULL CHECK (vat IN ('withoutNds','nds0','nds5','nds7','nds10','nds20','nds22')),
    close_kind text NOT NULL CHECK (close_kind IN ('act','upd1','upd2')),
    document_label text NOT NULL CHECK (char_length(document_label) BETWEEN 1 AND 160),
    approved_by uuid NOT NULL REFERENCES users(id),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE business_orders (
    order_id uuid PRIMARY KEY REFERENCES orders(id) ON DELETE RESTRICT,
    organization_id text NOT NULL,
    bank_id text NOT NULL,
    buyer_data jsonb NOT NULL,
    billing_snapshot jsonb NOT NULL,
    is_test boolean NOT NULL,
    promo_id uuid REFERENCES module_promo_codes(id) ON DELETE RESTRICT,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '7 days',
    contractor_id text,
    amount_received bigint NOT NULL DEFAULT 0,
    reconciliation text NOT NULL DEFAULT 'waiting' CHECK
        (reconciliation IN ('waiting','partial','verified','review')),
    reconciliation_reason text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX business_orders_promos ON business_orders(promo_id,is_test) WHERE promo_id IS NOT NULL;

CREATE TABLE elba_documents (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    order_id uuid NOT NULL REFERENCES business_orders(order_id) ON DELETE RESTRICT,
    organization_id text NOT NULL,
    kind text NOT NULL CHECK(kind IN ('bill','act','upd1','upd2')),
    document_number text NOT NULL UNIQUE,
    provider_id text,
    status text NOT NULL CHECK(status IN ('approval','queued','sending','issued','failed','review','cancelled')),
    detail text NOT NULL DEFAULT '',
    updated_at timestamptz NOT NULL DEFAULT now(),
    pdf bytea CHECK(octet_length(pdf) BETWEEN 8 AND 8388608),
    UNIQUE(organization_id,provider_id)
);
CREATE UNIQUE INDEX elba_one_bill ON elba_documents(order_id) WHERE kind='bill';
CREATE UNIQUE INDEX elba_one_close ON elba_documents(order_id) WHERE kind<>'bill';
CREATE INDEX elba_documents_in_queue ON elba_documents(updated_at) WHERE status IN ('queued','sending');

CREATE TABLE elba_audit (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    actor_id uuid NOT NULL REFERENCES users(id),
    order_id uuid REFERENCES business_orders(order_id),
    action text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE elba_bank_updates (
    organization_id text NOT NULL,
    bill_id text NOT NULL,
    event_id bigint NOT NULL,
    data jsonb NOT NULL,
    processed boolean NOT NULL DEFAULT false,
    retry_after timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id,bill_id)
);
