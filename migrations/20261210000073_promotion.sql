CREATE TABLE promotion_connections (
    provider text PRIMARY KEY CHECK (provider IN ('metrika','webmaster','google','direct')),
    client_id text NOT NULL,
    client_secret bytea NOT NULL,
    generation bigint NOT NULL DEFAULT 1,
    requested_write boolean NOT NULL DEFAULT false,
    credentials bytea,
    measurement_secret bytea,
    resource text NOT NULL DEFAULT '',
    discovered jsonb NOT NULL DEFAULT '[]',
    status text NOT NULL DEFAULT 'Не подключено',
    last_ok timestamptz,
    next_sync timestamptz NOT NULL DEFAULT now(),
    failures integer NOT NULL DEFAULT 0
);

CREATE TABLE promotion_oauth_state (
    token_hash bytea PRIMARY KEY,
    session_hash bytea NOT NULL,
    browser_hash bytea NOT NULL,
    generation bigint NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    provider text NOT NULL REFERENCES promotion_connections ON DELETE CASCADE,
    verifier text NOT NULL,
    write_requested boolean NOT NULL
);

CREATE TABLE promotion_snapshots (
    provider text NOT NULL REFERENCES promotion_connections ON DELETE CASCADE,
    report text NOT NULL,
    resource text NOT NULL,
    data jsonb NOT NULL,
    fetched_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (provider,report,resource)
);

CREATE TABLE promotion_goals (
    counter bigint NOT NULL,
    event text NOT NULL,
    goal_id bigint NOT NULL,
    synced_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (counter,event),
    UNIQUE (counter,goal_id)
);

CREATE TABLE promotion_visitors (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    token_hash bytea NOT NULL UNIQUE,
    policy_version text NOT NULL,
    choice_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    client_id text,
    yclid text
);
CREATE INDEX promotion_visitors_expiry ON promotion_visitors (expires_at);

CREATE TABLE promotion_orders (
    order_id uuid PRIMARY KEY REFERENCES orders ON DELETE CASCADE,
    visitor_id uuid NOT NULL REFERENCES promotion_visitors ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE promotion_events (
    event_key text PRIMARY KEY,
    event text NOT NULL CHECK (event IN ('market_paid','purchase','market_checkout','market_free_download')),
    visitor_id uuid REFERENCES promotion_visitors ON DELETE CASCADE,
    order_id uuid REFERENCES orders ON DELETE CASCADE,
    module_id uuid REFERENCES modules ON DELETE CASCADE,
    occurred_at timestamptz NOT NULL DEFAULT now(),
    due_at timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 0,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','accepted','unknown','skipped')),
    result text
);
CREATE INDEX promotion_events_due ON promotion_events (due_at,event_key) WHERE status='pending';

CREATE FUNCTION promotion_sale_events() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status='pending' AND NEW.status='paid' AND NEW.total_kopecks>0 AND NEW.provider<>'free' THEN
        INSERT INTO promotion_events (event_key,event,visitor_id,order_id,occurred_at)
        SELECT event||':'||NEW.id,event,a.visitor_id,NEW.id,coalesce(NEW.paid_at,now())
        FROM promotion_orders a, (VALUES ('market_paid'),('purchase')) AS e(event)
        WHERE a.order_id=NEW.id
          AND NOT EXISTS (SELECT FROM cloudpayments_orders p WHERE p.order_id=NEW.id AND (p.is_test OR p.smoke))
          AND NOT EXISTS (SELECT FROM business_orders b WHERE b.order_id=NEW.id AND b.is_test)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER promotion_order_paid AFTER UPDATE OF status ON orders
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION promotion_sale_events();

CREATE TABLE promotion_rules (
    campaign_id bigint PRIMARY KEY CHECK (campaign_id>0),
    enabled boolean NOT NULL DEFAULT false,
    spend_limit_kopecks bigint CHECK (spend_limit_kopecks>0),
    period text NOT NULL DEFAULT 'day' CHECK (period IN ('day','week')),
    landing_path text,
    require_purchase boolean NOT NULL DEFAULT false,
    consecutive_failures integer NOT NULL DEFAULT 0,
    last_probe timestamptz,
    outcome text NOT NULL DEFAULT '',
    paused_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE promotion_jobs (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    provider text NOT NULL CHECK (provider IN ('metrika','webmaster','google','direct','local')),
    action text NOT NULL,
    target text NOT NULL,
    params jsonb NOT NULL DEFAULT '{}',
    actor_id uuid REFERENCES users ON DELETE SET NULL,
    enqueued_at timestamptz NOT NULL DEFAULT now(),
    due_at timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 0,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','done','failed','unknown')),
    result text
);
CREATE UNIQUE INDEX promotion_job_once ON promotion_jobs (provider,action,target) WHERE status='pending';
CREATE INDEX promotion_jobs_due ON promotion_jobs (due_at,id) WHERE status='pending';

CREATE TABLE promotion_audit (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    actor_id uuid REFERENCES users ON DELETE SET NULL,
    action text NOT NULL,
    target text NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT now()
);

INSERT INTO permissions VALUES ('promotion.read','Просмотр сводки продвижения');
