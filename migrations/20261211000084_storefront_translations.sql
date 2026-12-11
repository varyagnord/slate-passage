ALTER TABLE public_locale_texts ADD COLUMN IF NOT EXISTS fields jsonb NOT NULL DEFAULT '{}';

-- Keep supplementary copy independent of the product description and its canonical URL.
CREATE OR REPLACE VIEW public_locale_translation_sources AS
SELECT s.on_docs, s.path, coalesce(m.source_lang,s.source_lang) AS source_lang,
       CASE WHEN s.content->>'html' ~ '<[^>]+(?:alt|title|aria-label)="[^"]*[А-Яа-яЁё]'
            THEN s.content||'{"accessible_copy":1}'::jsonb ELSE s.content END AS content
FROM public_locale_sources s
LEFT JOIN modules m ON NOT s.on_docs AND s.path='/module/'||m.slug
UNION ALL
SELECT false, '/module/'||m.slug||'#copy', m.source_lang,
       jsonb_build_object('title',m.title,'markdown',m.changelog_md,'fields',copy.fields)
FROM modules m
LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=m.source_lang
CROSS JOIN LATERAL (
    SELECT coalesce(jsonb_object_agg(k,v) FILTER (WHERE nullif(btrim(v),'') IS NOT NULL),'{}') AS fields
    FROM (
        SELECT 'search-title' AS k, e.search_title AS v UNION ALL
        SELECT 'search-description',e.search_description UNION ALL
        SELECT 'question:'||position, pair->>0
        FROM jsonb_array_elements(coalesce(e.faq,'[]')) WITH ORDINALITY AS faq(pair,position) UNION ALL
        SELECT 'answer:'||position, pair->>1
        FROM jsonb_array_elements(coalesce(e.faq,'[]')) WITH ORDINALITY AS faq(pair,position) UNION ALL
        SELECT 'caption:'||position, entry->>'alt'
        FROM jsonb_array_elements(m.gallery_media) WITH ORDINALITY AS gallery(entry,position)
        WHERE entry->>'type'='image' AND entry->>'url' IS DISTINCT FROM m.cover_url UNION ALL
        SELECT 'video:'||url, coalesce(max(nullif(btrim(v.title),'')),max(metadata.title))
        FROM (
            SELECT entry->>'source_url' AS url, entry->>'title' AS title
            FROM jsonb_array_elements(m.gallery_media) entry WHERE entry->>'type'='embed'
            UNION ALL SELECT unnest(m.description_videos),NULL
        ) v LEFT JOIN module_video_metadata metadata ON metadata.source_url=v.url
        WHERE url IS NOT NULL GROUP BY url UNION ALL
        SELECT 'archive:'||f.id, f.label
        FROM module_releases r JOIN module_release_files f ON f.release_id=r.id
        WHERE r.module_id=m.id AND f.label<>f.filename
    ) source_fields
) copy
WHERE (m.status='published' OR (m.status='archived' AND m.public_archive)) AND NOT m.is_demo
  AND (copy.fields<>'{}' OR btrim(m.changelog_md)<>'')
UNION ALL
SELECT false, '/#menu/'||(item->>'id'), 'ru',jsonb_build_object('title',item->>'label')
FROM site_settings s CROSS JOIN LATERAL jsonb_array_elements(s.value->'layout'->'menu') item
WHERE s.key='presentation' AND item->>'enabled'='true' AND nullif(btrim(item->>'label'),'') IS NOT NULL;

CREATE OR REPLACE VIEW public_locale_ready AS
    SELECT s.on_docs,s.path,s.source_lang,t.lang,t.title,t.summary,t.body_html,t.fields
    FROM public_locale_translation_sources s
    JOIN public_locale_texts t ON t.on_docs=s.on_docs AND t.path=s.path AND t.revision=md5(s.content::text)
    WHERE t.lang<>s.source_lang
    UNION ALL
    SELECT false,'/blog/'||p.slug,p.source_lang,t.lang,t.title,t.excerpt,t.content_html,'{}'::jsonb
    FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang<>p.source_lang
    WHERE p.is_published AND p.published_at<=now() AND NOT t.is_ai_translated
    AND NOT EXISTS (
        SELECT 1 FROM public_locale_texts l JOIN public_locale_sources s
            ON s.on_docs=l.on_docs AND s.path=l.path AND md5(s.content::text)=l.revision
        WHERE NOT l.on_docs AND l.path='/blog/'||p.slug AND l.lang=t.lang
    );
