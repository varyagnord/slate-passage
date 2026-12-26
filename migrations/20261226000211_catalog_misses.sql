SET LOCAL lock_timeout = '5s';

-- Only controlled topic labels. No raw phrases, guest cookies or contact details.
CREATE TABLE catalog_miss_topics (
    topic text NOT NULL CHECK (char_length(topic) BETWEEN 2 AND 64),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    last_seen timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, topic)
);
CREATE INDEX catalog_miss_expiry ON catalog_miss_topics(last_seen);

CREATE FUNCTION erase_catalog_misses() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM catalog_miss_topics WHERE user_id = NEW.id;
    RETURN NEW;
END $$;
CREATE TRIGGER catalog_misses_erasure AFTER UPDATE OF is_anonymized ON users
FOR EACH ROW WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
EXECUTE FUNCTION erase_catalog_misses();
