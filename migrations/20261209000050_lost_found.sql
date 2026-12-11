-- Only a transition from a public listing creates a public archive. Historic
-- archives with unknown provenance stay private until a curator verifies them.
ALTER TABLE modules ADD COLUMN public_archive boolean NOT NULL DEFAULT false;
CREATE TABLE catalog_route_history (
    on_docs boolean NOT NULL, path text NOT NULL,
    module_id uuid REFERENCES modules ON DELETE SET NULL,
    chapter_id uuid REFERENCES module_docs_pages ON DELETE SET NULL,
    PRIMARY KEY(on_docs,path)
);
CREATE FUNCTION catalog_archive_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status='archived' AND OLD.status='published' AND NOT OLD.is_demo THEN
        NEW.public_archive := true;
    ELSIF NEW.status<>'archived' THEN
        NEW.public_archive := false;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER catalog_archive_transition BEFORE UPDATE OF status ON modules
FOR EACH ROW EXECUTE FUNCTION catalog_archive_transition();
CREATE FUNCTION catalog_remember_module() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.is_demo OR NOT (OLD.status='published' OR (OLD.status='archived' AND OLD.public_archive)) THEN RETURN OLD; END IF;
    IF TG_OP='UPDATE' AND (OLD.slug=NEW.slug OR NOT (NEW.status='published' OR NEW.public_archive)) THEN RETURN NEW; END IF;
    INSERT INTO catalog_route_history VALUES(false,'/module/'||OLD.slug,OLD.id,NULL),(true,'/'||OLD.slug,OLD.id,NULL)
    ON CONFLICT(on_docs,path) DO UPDATE SET module_id=excluded.module_id,chapter_id=NULL;
    INSERT INTO catalog_route_history
      SELECT true,'/'||OLD.slug||'/'||d.slug,OLD.id,d.id FROM module_docs_pages d WHERE d.module_id=OLD.id AND d.is_published
      ON CONFLICT(on_docs,path) DO UPDATE SET module_id=excluded.module_id,chapter_id=excluded.chapter_id;
    RETURN OLD;
END $$;
CREATE TRIGGER catalog_remember_rename AFTER UPDATE OF slug ON modules FOR EACH ROW EXECUTE FUNCTION catalog_remember_module();
CREATE TRIGGER catalog_remember_removal BEFORE DELETE ON modules FOR EACH ROW EXECUTE FUNCTION catalog_remember_module();

CREATE TABLE module_match_profiles (
    module_id uuid PRIMARY KEY REFERENCES modules ON DELETE CASCADE,
    task text NOT NULL CHECK(length(task) BETWEEN 1 AND 100),
    integration text NOT NULL CHECK(length(integration) BETWEEN 1 AND 100)
);
CREATE INDEX module_match_task ON module_match_profiles(task,integration);
INSERT INTO module_match_profiles SELECT m.id,p.task,p.integration FROM modules m JOIN (VALUES
 ('indexnow','search-index','IndexNow'),('google-indexing-api','search-index','Google Indexing API'),
 ('easychat-opencart','live-chat','EasyChat'),('tbank-acquiring','card-payment','Т-Банк'),
 ('sapsan','bulk-edit','OpenCart'),('strizh','customer-login','OpenCart')
) p(slug,task,integration) ON m.slug=p.slug;
CREATE TABLE module_alternatives (
    source_id uuid REFERENCES modules ON DELETE CASCADE,
    target_id uuid REFERENCES modules ON DELETE CASCADE,
    decision text NOT NULL CHECK(decision IN ('successor','pin','exclude')),
    explanation text NOT NULL DEFAULT '' CHECK(length(explanation)<=350),
    PRIMARY KEY(source_id,target_id), CHECK(source_id<>target_id)
);
CREATE UNIQUE INDEX module_single_successor ON module_alternatives(source_id) WHERE decision='successor';
CREATE TABLE module_successor_suggestions (
    source_id uuid PRIMARY KEY REFERENCES modules ON DELETE CASCADE,
    target_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE, CHECK(source_id<>target_id)
);
CREATE OR REPLACE VIEW public_locale_sources AS
    SELECT false AS on_docs, '/module/'||m.slug AS path, 'ru'::text AS source_lang,
           jsonb_build_object('title',m.title,'summary',m.short_summary,'html',m.description_html) AS content
    FROM modules m WHERE (m.status='published' OR (m.status='archived' AND m.public_archive)) AND NOT m.is_demo
    UNION ALL
    SELECT false,'/catalog/'||c.slug,'ru',jsonb_build_object('title',c.name_ru,'summary',c.description)
    FROM categories c WHERE c.published AND EXISTS (
        SELECT 1 FROM modules m WHERE m.status='published' AND NOT m.is_demo AND
        (m.category_id=c.id OR EXISTS (SELECT 1 FROM module_extra_categories x WHERE x.module_id=m.id AND x.category_id=c.id)))
    UNION ALL
    SELECT false,'/blog/'||p.slug,p.source_lang,
           jsonb_build_object('title',t.title,'summary',t.excerpt,'html',t.content_html)
    FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
    WHERE p.is_published AND p.published_at<=now()
    UNION ALL
    SELECT false,'/news/'||n.slug,'ru',jsonb_build_object('title',n.title,'summary',n.excerpt,'html',n.content_html)
    FROM site_news n WHERE n.published_at<=now()
    UNION ALL
    SELECT true,'/'||m.slug||'/'||d.slug,'ru',
           jsonb_build_object('title',d.title,'html',d.content_html)
    FROM modules m JOIN module_docs_pages d ON d.module_id=m.id
    WHERE (m.status='published' OR (m.status='archived' AND m.public_archive)) AND d.is_published AND NOT m.is_demo
    UNION ALL SELECT false,'/forum/'||c.slug,'ru',jsonb_build_object('title',c.title,'summary',c.description)
    FROM forum_categories c
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug,t.source_lang,jsonb_build_object('title',t.title,'html',t.body_html)
    FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id WHERE NOT t.hidden
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug||'#post-'||p.id,p.source_lang,jsonb_build_object('title',t.title,'html',p.body_html)
    FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id JOIN forum_categories c ON c.id=t.category_id WHERE NOT p.hidden AND NOT t.hidden;
