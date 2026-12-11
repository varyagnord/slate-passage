ALTER TABLE promotion_rules ADD COLUMN revision bigint NOT NULL DEFAULT 1;
CREATE TABLE promotion_alice_imports (
    host text PRIMARY KEY,
    data jsonb NOT NULL,
    uploaded_at timestamptz NOT NULL DEFAULT now()
);
