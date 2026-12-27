-- GR-07: explicit one-shot demand, transactional inbox + push and durable mail delivery.
SET LOCAL lock_timeout = '5s';

ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS demand_topics TEXT[] NOT NULL DEFAULT '{}';

-- Each topic / platform pair has its own eligibility time. Adding another topic
-- or CMS version must not re-advertise existing combinations to later watchers.
CREATE TABLE demand_offers (
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    topic_slug TEXT NOT NULL,
    version_hint TEXT NOT NULL,
    available_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (module_id, topic_slug, version_hint)
);
CREATE INDEX idx_demand_offer_match ON demand_offers(topic_slug,version_hint,available_at,module_id);

CREATE FUNCTION mark_demand_availability() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    versions text[] := ARRAY[''];
    topics text[] := NEW.demand_topics;
    added int;
BEGIN
    IF TG_OP='UPDATE' AND (OLD.status, OLD.is_demo, OLD.demand_topics, OLD.compatible_builds)
          IS NOT DISTINCT FROM (NEW.status, NEW.is_demo, NEW.demand_topics, NEW.compatible_builds) THEN
        RETURN NULL;
    END IF;
    IF NEW.status <> 'published' OR NEW.is_demo THEN topics := '{}'; END IF;
    IF NEW.compatible_builds && ARRAY['oc40','oc41'] THEN versions:=array_append(versions,'OpenCart 4'); END IF;
    IF 'oc30'=ANY(NEW.compatible_builds) THEN versions:=array_append(versions,'OpenCart 3'); END IF;
    IF 'oc23'=ANY(NEW.compatible_builds) THEN versions:=array_append(versions,'OpenCart 2.3'); END IF;
    IF 'ocstore30'=ANY(NEW.compatible_builds) THEN versions:=array_append(versions,'ocStore 3'); END IF;
    DELETE FROM demand_offers WHERE module_id=NEW.id
        AND NOT (topic_slug=ANY(topics) AND version_hint=ANY(versions));
    INSERT INTO demand_offers(module_id,topic_slug,version_hint)
    SELECT NEW.id,t,v FROM unnest(topics) t CROSS JOIN unnest(versions) v
    ON CONFLICT DO NOTHING;
    GET DIAGNOSTICS added = ROW_COUNT;
    IF added>0 THEN PERFORM pg_notify('miro_demand_available', ''); END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER mark_demand_availability AFTER INSERT OR UPDATE OF status, is_demo, demand_topics, compatible_builds
ON modules FOR EACH ROW EXECUTE FUNCTION mark_demand_availability();

ALTER TABLE developer_demand_watches
    ADD COLUMN IF NOT EXISTS unsubscribed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS generation BIGINT NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS demand_watch_deliveries (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    watch_id    UUID NOT NULL REFERENCES developer_demand_watches(id) ON DELETE CASCADE,
    generation  BIGINT NOT NULL,
    user_id     UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id   UUID REFERENCES modules(id) ON DELETE SET NULL,
    topic_slug  TEXT NOT NULL CHECK (char_length(topic_slug) BETWEEN 2 AND 80),
    channel     TEXT NOT NULL DEFAULT 'bell_only' CHECK (channel IN ('email_and_bell', 'bell_only')),
    sent_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    email_sent_at TIMESTAMPTZ,
    cancelled_at TIMESTAMPTZ,
    attempts    INT NOT NULL DEFAULT 0,
    next_attempt TIMESTAMPTZ NOT NULL DEFAULT now(),
    claim       UUID,
    UNIQUE (watch_id, generation)
);

CREATE INDEX idx_demand_mail_ready ON demand_watch_deliveries(next_attempt,id)
    WHERE email_sent_at IS NULL AND cancelled_at IS NULL AND attempts < 8;

CREATE INDEX IF NOT EXISTS idx_modules_demand_topics_published
    ON modules USING GIN (demand_topics)
    WHERE status = 'published';

CREATE INDEX IF NOT EXISTS idx_demand_watches_pending_cover
    ON developer_demand_watches (consent_given_at,id)
    INCLUDE (user_id, topic_slug, oc_version_hint, generation)
    WHERE notified_at IS NULL AND unsubscribed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_demand_deliveries_topic_recent
    ON demand_watch_deliveries (lower(topic_slug), sent_at DESC);
