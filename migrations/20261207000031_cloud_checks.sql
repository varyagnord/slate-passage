ALTER TABLE cloudpayments_orders
    ADD COLUMN fiscal_source text NOT NULL DEFAULT 'cloud_kassir_own_kkt'
        CHECK (fiscal_source IN ('cloud_checks', 'cloud_kassir_own_kkt')),
    ADD COLUMN terminal_public_id text,
    ADD COLUMN smoke boolean NOT NULL DEFAULT false;

CREATE UNIQUE INDEX cloudpayments_one_live_smoke ON cloudpayments_orders (terminal_public_id)
    WHERE smoke;

ALTER TABLE cloudkassir_receipts
    ADD COLUMN source text NOT NULL DEFAULT 'cloud_kassir_own_kkt',
    ADD COLUMN transaction_id text,
    ADD COLUMN refund_transaction_id text REFERENCES cloudpayments_refunds(transaction_id),
    ADD COLUMN confirmed_at timestamptz;
UPDATE cloudkassir_receipts SET confirmed_at=received_at;
CREATE UNIQUE INDEX cloud_receipt_one_refund ON cloudkassir_receipts (refund_transaction_id)
    WHERE refund_transaction_id IS NOT NULL;
