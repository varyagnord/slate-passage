ALTER TABLE cloudpayments_orders ADD COLUMN smoke_released boolean NOT NULL DEFAULT false;
UPDATE cloudpayments_orders p SET smoke_released=true FROM orders o
    WHERE p.order_id=o.id AND p.smoke AND o.status='failed';
DROP INDEX cloudpayments_one_live_smoke;
CREATE UNIQUE INDEX cloudpayments_one_live_smoke ON cloudpayments_orders(terminal_public_id)
    WHERE smoke AND NOT smoke_released;

CREATE TABLE cloudpayments_refund_requests (
    id uuid PRIMARY KEY,
    order_id uuid NOT NULL REFERENCES cloudpayments_orders(order_id),
    actor_id uuid NOT NULL REFERENCES users(id),
    amount_kopecks bigint NOT NULL CHECK (amount_kopecks>0),
    prior_refunded_kopecks bigint NOT NULL CHECK (prior_refunded_kopecks>=0),
    status text NOT NULL CHECK (status IN ('sending','sent','review','rejected','confirmed')),
    transaction_id text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX cloudpayments_one_open_refund ON cloudpayments_refund_requests(order_id)
    WHERE status IN ('sending','sent','review');
