ALTER TABLE autopublish_route_graph DROP CONSTRAINT autopublish_route_graph_source_kind_check,
 ADD CHECK(source_kind IN ('news','blog','module_new','module_release','forum_digest','exchange_top'));
ALTER TABLE autopublish_outbox DROP CONSTRAINT autopublish_outbox_source_kind_check,
 ADD CHECK(source_kind IN ('news','blog','module_new','module_release','forum_digest','exchange_top','test'));
CREATE TABLE press_settings(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 links boolean NOT NULL DEFAULT true, inspections boolean NOT NULL DEFAULT true,
 plans boolean NOT NULL DEFAULT false, refresh boolean NOT NULL DEFAULT false,
 launches text NOT NULL DEFAULT 'draft' CHECK(launches IN ('off','draft','publish')),
 releases text NOT NULL DEFAULT 'draft' CHECK(releases IN ('off','draft','publish')),
 revision bigint NOT NULL DEFAULT 1
);
INSERT INTO press_settings DEFAULT VALUES;
CREATE TABLE press_events(
 id uuid PRIMARY KEY DEFAULT uuidv7(),module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
 kind text NOT NULL CHECK(kind IN ('module_new','module_release')),version text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(),handled boolean NOT NULL DEFAULT false,
 news_id uuid REFERENCES site_news ON DELETE SET NULL
);
CREATE UNIQUE INDEX press_first ON press_events(module_id) WHERE kind='module_new';
CREATE UNIQUE INDEX press_version ON press_events(module_id,version) WHERE kind='module_release';
CREATE INDEX press_pending ON press_events(created_at) WHERE NOT handled;
INSERT INTO press_events(module_id,kind,version,handled)
 SELECT id,'module_new',coalesce(current_version,''),true FROM modules WHERE status='published' AND NOT is_demo;
CREATE FUNCTION queue_press_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='INSERT' OR OLD.status<>'published' THEN
  INSERT INTO press_events(module_id,kind,version) VALUES(NEW.id,'module_new',coalesce(NEW.current_version,'')) ON CONFLICT DO NOTHING;
 ELSIF NEW.current_version IS DISTINCT FROM OLD.current_version AND nullif(NEW.current_version,'') IS NOT NULL THEN
  INSERT INTO press_events(module_id,kind,version) VALUES(NEW.id,'module_release',NEW.current_version) ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER press_event AFTER INSERT OR UPDATE OF status,current_version ON modules
 FOR EACH ROW WHEN(NEW.status='published' AND NOT NEW.is_demo) EXECUTE FUNCTION queue_press_event();
CREATE TABLE press_visits(
 visitor_id uuid REFERENCES promotion_visitors ON DELETE CASCADE,
 module_id uuid REFERENCES modules ON DELETE CASCADE,
 post_id uuid NOT NULL REFERENCES blog_posts ON DELETE CASCADE,
 clicked_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(visitor_id,module_id,post_id,clicked_at)
);
CREATE INDEX press_expire ON press_visits(clicked_at);
CREATE TABLE press_refresh(post_id uuid REFERENCES blog_posts ON DELETE CASCADE,reason text, draft_id uuid REFERENCES ai_blog_drafts ON DELETE CASCADE,PRIMARY KEY(post_id,reason));
CREATE TABLE press_links(
 post_id uuid REFERENCES blog_posts ON DELETE CASCADE,
 kind text CHECK(kind IN ('module','article','docs','forum')),
 target uuid NOT NULL, score real NOT NULL,PRIMARY KEY(post_id,kind,target));
CREATE INDEX press_reverse ON press_links(target,kind);
CREATE INDEX press_inspections ON promotion_jobs(target,enqueued_at DESC) WHERE provider='google' AND action='inspect';
CREATE UNIQUE INDEX press_active_topic ON editorial_plan(author_id,lower(trim(topic))) WHERE NOT archived AND post_id IS NULL;
CREATE TABLE press_pins(post_slug text,target_slug text,PRIMARY KEY(post_slug,target_slug));
INSERT INTO press_pins VALUES
 ('opencart-payment-status','tbank-acquiring'),('opencart-payment-status','tbank-acquiring/payments'),
 ('opencart-payment-status','tbank-test-payment'),('opencart-supplier-prices','sapsan'),
 ('opencart-supplier-prices','sapsan/bulk-changes'),('check-opencart-module-before-install','diagnostics');
CREATE TABLE press_published(draft_id uuid PRIMARY KEY REFERENCES ai_blog_drafts ON DELETE CASCADE,post_id uuid NOT NULL REFERENCES blog_posts ON DELETE CASCADE);
CREATE INDEX press_news ON press_events(news_id) WHERE news_id IS NOT NULL;
