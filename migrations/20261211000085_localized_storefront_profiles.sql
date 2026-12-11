CREATE OR REPLACE VIEW public_locale_page_sources AS
SELECT s.on_docs, s.path, coalesce(m.source_lang,s.source_lang) AS source_lang,
       CASE WHEN s.content->>'html' ~ '<[^>]+(?:alt|title|aria-label)="[^"]*[А-Яа-яЁё]'
            THEN s.content||'{"accessible_copy":1}'::jsonb ELSE s.content END AS content
FROM public_locale_sources s
LEFT JOIN modules m ON NOT s.on_docs AND s.path='/module/'||m.slug;

-- Keep supplementary copy out of hot queries for catalog pages and hreflang.
CREATE OR REPLACE VIEW public_locale_ready AS
SELECT s.on_docs,s.path,s.source_lang,t.lang,t.title,t.summary,t.body_html,t.fields
FROM public_locale_page_sources s
JOIN public_locale_texts t ON t.on_docs=s.on_docs AND t.path=s.path AND t.revision=md5(s.content::text)
WHERE t.lang<>s.source_lang
UNION ALL
SELECT false,'/blog/'||p.slug,p.source_lang,t.lang,t.title,t.excerpt,t.content_html,'{}'::jsonb
FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang<>p.source_lang
WHERE p.is_published AND p.published_at<=now() AND NOT t.is_ai_translated
AND NOT EXISTS (
    SELECT 1 FROM public_locale_texts l JOIN public_locale_page_sources s
        ON s.on_docs=l.on_docs AND s.path=l.path AND md5(s.content::text)=l.revision
    WHERE NOT l.on_docs AND l.path='/blog/'||p.slug AND l.lang=t.lang
);

CREATE OR REPLACE VIEW public_locale_supplement_sources AS
SELECT on_docs,path,source_lang,content FROM public_locale_translation_sources
WHERE NOT on_docs AND (path LIKE '/module/%#copy' OR path LIKE '/#menu/%')
UNION ALL
SELECT false,'/authors#bio/'||id,'ru',jsonb_build_object('title',display_name,'summary',bio)
FROM users WHERE is_seller AND seller_status='approved' AND NOT is_anonymized AND btrim(bio)<>'';

CREATE OR REPLACE VIEW public_locale_supplement_ready AS
SELECT s.on_docs,s.path,s.source_lang,t.lang,t.title,t.summary,t.body_html,t.fields
FROM public_locale_supplement_sources s
JOIN public_locale_texts t ON t.on_docs=s.on_docs AND t.path=s.path AND t.revision=md5(s.content::text)
WHERE NOT t.on_docs AND t.lang<>s.source_lang;

CREATE OR REPLACE VIEW translated_locale_inputs AS
SELECT * FROM public_locale_page_sources
UNION ALL SELECT * FROM public_locale_supplement_sources;
