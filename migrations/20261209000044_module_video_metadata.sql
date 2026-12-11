-- NULL marks descriptions written before inline video discovery.
ALTER TABLE modules ADD COLUMN description_videos text[];
CREATE TABLE module_video_metadata (
    source_url text PRIMARY KEY, embed_url text, title text, thumbnail text,
    refresh_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX module_video_refresh ON module_video_metadata(refresh_at);
CREATE INDEX module_video_embed ON module_video_metadata(embed_url);
CREATE FUNCTION enqueue_module_video_metadata() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO module_video_metadata(source_url)
    SELECT url FROM (
        SELECT unnest(NEW.description_videos) AS url UNION
        SELECT e->>'source_url' FROM jsonb_array_elements(NEW.gallery_media) e WHERE e->>'type'='embed'
    ) urls WHERE length(url) BETWEEN 1 AND 600 ON CONFLICT DO NOTHING;
    RETURN NEW;
END $$;
CREATE TRIGGER module_video_metadata_enqueue AFTER INSERT OR UPDATE OF gallery_media,description_videos ON modules
FOR EACH ROW EXECUTE FUNCTION enqueue_module_video_metadata();
