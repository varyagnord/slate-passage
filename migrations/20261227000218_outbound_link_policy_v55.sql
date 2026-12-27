-- v55: Outbound link policy probe cache (7-day TTL, zero hot-path DB overhead).
-- Used only by the async HEAD redirect probe worker for unknown external URLs;
-- known competitors, shorteners, file hosts, and external archives are blocked
-- in-memory by `crates/app/src/services/link_policy.rs`.

CREATE TABLE IF NOT EXISTS outbound_link_probe_cache (
    url_hash      BYTEA PRIMARY KEY,
    url_host      TEXT NOT NULL,
    status        TEXT NOT NULL CHECK (status IN ('ok', 'redirect_competitor', 'direct_archive', 'timeout', 'blocked_ssrf')),
    final_host    TEXT,
    content_type  TEXT,
    checked_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at    TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '7 days')
);

CREATE INDEX IF NOT EXISTS idx_outbound_link_probe_expires
    ON outbound_link_probe_cache (expires_at);

-- Refresh only public descriptions. Keep the queue separate from modules so
-- issuing a lease or refreshing scores never dirties the card edit revision.
CREATE TABLE listing_policy (
    module_id uuid PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
    due_at timestamptz NOT NULL DEFAULT now(),
    lease uuid,
    weight smallint NOT NULL DEFAULT 100 CHECK (weight IN (70,100,130)),
    novelty smallint CHECK (novelty BETWEEN 0 AND 100),
    blocked bytea[] NOT NULL DEFAULT '{}'
);
CREATE INDEX listing_policy_due ON listing_policy(due_at,module_id);

CREATE FUNCTION queue_listing_policy() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status='published' AND NOT NEW.is_demo THEN
        INSERT INTO listing_policy(module_id) VALUES(NEW.id)
        ON CONFLICT(module_id) DO UPDATE SET due_at=now(), lease=NULL, weight=100, novelty=NULL;
    ELSE
        DELETE FROM listing_policy WHERE module_id=NEW.id;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER refresh_listing_policy_insert AFTER INSERT ON modules
FOR EACH ROW EXECUTE FUNCTION queue_listing_policy();
CREATE TRIGGER refresh_listing_policy_change AFTER UPDATE OF status, is_demo, description_html, current_version, seller_id ON modules
FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status OR OLD.is_demo IS DISTINCT FROM NEW.is_demo
    OR OLD.description_html IS DISTINCT FROM NEW.description_html OR OLD.current_version IS DISTINCT FROM NEW.current_version
    OR OLD.seller_id IS DISTINCT FROM NEW.seller_id)
EXECUTE FUNCTION queue_listing_policy();
INSERT INTO listing_policy(module_id) SELECT id FROM modules WHERE status='published' AND NOT is_demo ON CONFLICT DO NOTHING;
