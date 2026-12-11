-- Keep stable object identities so a second rename doesn't create a chain.
CREATE FUNCTION remember_public_chapter() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE parent_slug text;
BEGIN
    IF NOT OLD.is_published THEN RETURN OLD; END IF;
    IF TG_OP='UPDATE' AND (OLD.slug=NEW.slug OR NOT NEW.is_published) THEN RETURN NEW; END IF;
    SELECT slug INTO parent_slug FROM modules WHERE id=OLD.module_id AND NOT is_demo
        AND (status='published' OR (status='archived' AND public_archive));
    IF FOUND THEN
        INSERT INTO catalog_route_history VALUES(true,'/'||parent_slug||'/'||OLD.slug,OLD.module_id,OLD.id)
        ON CONFLICT(on_docs,path) DO UPDATE SET module_id=excluded.module_id,chapter_id=excluded.chapter_id;
    END IF;
    RETURN OLD;
END $$;
CREATE TRIGGER remember_chapter_move AFTER UPDATE OF slug ON module_docs_pages FOR EACH ROW EXECUTE FUNCTION remember_public_chapter();
CREATE TRIGGER remember_chapter_removal BEFORE DELETE ON module_docs_pages FOR EACH ROW EXECUTE FUNCTION remember_public_chapter();

CREATE TABLE editorial_route_history (
    path text PRIMARY KEY, blog_id uuid REFERENCES blog_posts ON DELETE SET NULL,
    news_id uuid REFERENCES site_news ON DELETE SET NULL, CHECK(num_nonnulls(blog_id,news_id)<=1)
);
CREATE FUNCTION remember_public_article() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.published_at IS NULL OR OLD.published_at>now() THEN RETURN OLD; END IF;
    IF TG_TABLE_NAME='blog_posts' THEN
        IF NOT OLD.is_published THEN RETURN OLD; END IF;
    END IF;
    IF TG_OP='UPDATE' THEN
        IF NEW.slug=OLD.slug OR NEW.published_at IS NULL OR NEW.published_at>now() THEN RETURN NEW; END IF;
        IF TG_TABLE_NAME='blog_posts' THEN
            IF NOT NEW.is_published THEN RETURN NEW; END IF;
        END IF;
    END IF;
    IF TG_TABLE_NAME='blog_posts' THEN
        INSERT INTO editorial_route_history(path,blog_id) VALUES('/blog/'||OLD.slug,OLD.id)
        ON CONFLICT(path) DO UPDATE SET blog_id=excluded.blog_id;
    ELSE
        INSERT INTO editorial_route_history(path,news_id) VALUES('/news/'||OLD.slug,OLD.id)
        ON CONFLICT(path) DO UPDATE SET news_id=excluded.news_id;
    END IF;
    RETURN OLD;
END $$;
CREATE TRIGGER remember_blog_move AFTER UPDATE OF slug ON blog_posts FOR EACH ROW EXECUTE FUNCTION remember_public_article();
CREATE TRIGGER remember_blog_removal BEFORE DELETE ON blog_posts FOR EACH ROW EXECUTE FUNCTION remember_public_article();
CREATE TRIGGER remember_news_move AFTER UPDATE OF slug ON site_news FOR EACH ROW EXECUTE FUNCTION remember_public_article();
CREATE TRIGGER remember_news_removal BEFORE DELETE ON site_news FOR EACH ROW EXECUTE FUNCTION remember_public_article();
