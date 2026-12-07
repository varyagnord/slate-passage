ALTER TABLE media_images
    ADD COLUMN poster_ready boolean NOT NULL DEFAULT false,
    ADD COLUMN duration_ms integer CHECK (duration_ms > 0);

UPDATE modules
SET gallery_media = (
    SELECT jsonb_agg(entry ORDER BY CASE
        WHEN entry->>'type' = 'embed' THEN 0
        WHEN entry->>'url' = '/static/products/tbank-parts-connection.avif' THEN 1
        ELSE 2 END, position)
    FROM jsonb_array_elements(gallery_media || CASE
        WHEN gallery_media @> '[{"url":"/static/products/tbank-parts-connection.avif"}]' THEN '[]'::jsonb
        ELSE '[{"type":"image","url":"/static/products/tbank-parts-connection.avif","alt":"Настройки подключения Т-Банка в OpenCart"}]'::jsonb END)
        WITH ORDINALITY AS gallery(entry, position)
)
WHERE slug = 'tbank-acquiring';
