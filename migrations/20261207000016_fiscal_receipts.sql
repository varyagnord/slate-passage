CREATE TABLE cloudkassir_receipts (
    id TEXT PRIMARY KEY,
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('Income','IncomeReturn')),
    amount_kopecks BIGINT NOT NULL CHECK (amount_kopecks>0),
    fiscal_number TEXT NOT NULL,
    document_number TEXT NOT NULL,
    fiscal_sign TEXT NOT NULL,
    receipt_url TEXT NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX cloudkassir_receipts_order ON cloudkassir_receipts(order_id,kind);
