-- Only the closed direct licence pilot can opt in. Never rewrite historical fiscal routes.
ALTER TABLE cloudpayments_orders DROP CONSTRAINT cloudpayments_orders_fiscal_source_check;
ALTER TABLE cloudpayments_orders ADD CHECK(fiscal_source IN ('cloud_checks','cloud_kassir_own_kkt','npd_kkt','mspos'));
ALTER TABLE cloudpayments_orders ADD CHECK(fiscal_source <> 'mspos' OR (smoke AND NOT is_test));
CREATE FUNCTION protect_kkt_route() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.fiscal_source IS DISTINCT FROM OLD.fiscal_source OR
    NEW.terminal_public_id IS DISTINCT FROM OLD.terminal_public_id THEN
    RAISE EXCEPTION 'immutable acquiring and fiscal route';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER freeze_kkt BEFORE UPDATE OF fiscal_source, terminal_public_id ON cloudpayments_orders
FOR EACH ROW EXECUTE FUNCTION protect_kkt_route();

CREATE TABLE mspos_control (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 revision bigint NOT NULL DEFAULT 0,
 mode text NOT NULL DEFAULT 'configured' CHECK(mode IN ('configured','pause','mspos')),
 alive_until timestamptz, last_contact timestamptz, ofd_queue integer CHECK(ofd_queue>=0),
 shift_open boolean, terminal text
);
INSERT INTO mspos_control DEFAULT VALUES;
CREATE TABLE mspos_audit (
 revision bigint PRIMARY KEY, actor uuid NOT NULL, mode text NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE mspos_jobs (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 order_id uuid NOT NULL REFERENCES cloudpayments_orders(order_id),
 operation text NOT NULL, kind text NOT NULL CHECK(kind IN ('Income','IncomeReturn')),
 amount bigint NOT NULL CHECK(amount BETWEEN 1 AND 1000),
 body jsonb NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 claimed_at timestamptz, terminal text, proof jsonb,
 delivery text NOT NULL DEFAULT 'site' CHECK(delivery IN ('site','ofd')),
 ofd_at timestamptz, email_reserved timestamptz, emailed timestamptz,
 unique(order_id,operation),
 CHECK((kind='Income')=(operation='sale')),
 CHECK(proof IS NULL OR claimed_at IS NOT NULL),
 CHECK(ofd_at IS NULL OR proof IS NOT NULL),
 CHECK(emailed IS NULL OR email_reserved IS NOT NULL)
);
CREATE UNIQUE INDEX mspos_one_inflight ON mspos_jobs ((true)) WHERE claimed_at IS NOT NULL AND proof IS NULL;
CREATE UNIQUE INDEX mspos_fd ON mspos_jobs ((proof->>'fn'),(proof->>'fd')) WHERE proof IS NOT NULL;
CREATE INDEX mspos_wait ON mspos_jobs(created_at) WHERE ofd_at IS NULL;
CREATE INDEX mspos_mail ON mspos_jobs(created_at) WHERE ofd_at IS NOT NULL AND emailed IS NULL;
