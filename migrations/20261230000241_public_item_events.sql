-- Publish identifiers only. PostgreSQL delivers NOTIFY only after commit.
CREATE FUNCTION miro_public_item_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.status = 'published' AND NEW.status = 'published' AND
       ROW(OLD.cover_url, OLD.gallery_media, OLD.price_kopecks, OLD.current_version, OLD.description_html)
       IS DISTINCT FROM
       ROW(NEW.cover_url, NEW.gallery_media, NEW.price_kopecks, NEW.current_version, NEW.description_html) THEN
        PERFORM pg_notify('miro_cache_epochs','public-item:' || NEW.slug || ':' || pg_current_xact_id()::text);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER miro_public_item AFTER UPDATE OF cover_url, gallery_media, price_kopecks, current_version, description_html
ON modules FOR EACH ROW EXECUTE FUNCTION miro_public_item_changed();
