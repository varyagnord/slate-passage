ALTER TABLE favorite_settings ADD COLUMN cadence int NOT NULL DEFAULT 10 CHECK(cadence IN (10,1440,10080)),
 ADD COLUMN grouped boolean NOT NULL DEFAULT true;
ALTER TABLE customer_favorites ADD COLUMN cadence int NOT NULL DEFAULT 10 CHECK(cadence IN (10,1440,10080));
CREATE TABLE favorite_daily (
 module_id uuid REFERENCES modules ON DELETE CASCADE,
 day date NOT NULL DEFAULT (now() AT TIME ZONE 'Europe/Moscow')::date,
 added bigint NOT NULL DEFAULT 0,removed bigint NOT NULL DEFAULT 0,PRIMARY KEY(module_id,day)
);
CREATE FUNCTION favorite_history_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='DELETE' AND NOT EXISTS(SELECT FROM modules WHERE id=OLD.module_id) THEN RETURN NULL; END IF;
 INSERT INTO favorite_daily(module_id,added,removed)
 VALUES(coalesce(NEW.module_id,OLD.module_id),(TG_OP='INSERT')::int,(TG_OP='DELETE')::int)
 ON CONFLICT(module_id,day) DO UPDATE SET added=favorite_daily.added+excluded.added,removed=favorite_daily.removed+excluded.removed;
 RETURN NULL;
END $$;
CREATE TRIGGER favorite_history AFTER INSERT OR DELETE ON customer_favorites
 FOR EACH ROW EXECUTE FUNCTION favorite_history_event();
CREATE TABLE favorite_campaign (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(), module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
 seller_id uuid NOT NULL REFERENCES users ON DELETE CASCADE, name text NOT NULL CHECK(length(name) BETWEEN 1 AND 64),
 created_at timestamptz NOT NULL DEFAULT now(), UNIQUE(module_id,seller_id,name)
);
CREATE TABLE favorite_visit (
 campaign_id uuid REFERENCES favorite_campaign ON DELETE CASCADE,
 visitor_id uuid REFERENCES promotion_visitors ON DELETE CASCADE,
 visited_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(campaign_id,visitor_id)
);
CREATE INDEX favorite_visit_visitor ON favorite_visit(visitor_id);
CREATE INDEX favorite_visit_date ON favorite_visit(visited_at,campaign_id);
CREATE FUNCTION favorite_campaign_visit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.revoked_at IS NOT NULL THEN
  DELETE FROM favorite_visit WHERE visitor_id=NEW.id;
 ELSIF NEW.utm_source='miro_author' AND NEW.utm_campaign ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN
  INSERT INTO favorite_visit SELECT c.id,NEW.id,now() FROM favorite_campaign c WHERE c.id=NEW.utm_campaign::uuid
  ON CONFLICT DO NOTHING;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER favorite_visit_event AFTER INSERT OR UPDATE OF utm_campaign,revoked_at ON promotion_visitors
 FOR EACH ROW EXECUTE FUNCTION favorite_campaign_visit();
