-- Sources use canonical paths; a fingerprint invalidates translations only when reader-facing content changes.
CREATE VIEW public_locale_sources AS
    SELECT false AS on_docs, '/module/'||m.slug AS path, 'ru'::text AS source_lang,
           jsonb_build_object('title',m.title,'summary',m.short_summary,'html',m.description_html) AS content
    FROM modules m WHERE m.status='published' AND NOT m.is_demo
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
    WHERE m.status='published' AND d.is_published AND NOT m.is_demo;

CREATE TABLE public_locale_texts (
    on_docs boolean NOT NULL,
    path text NOT NULL,
    lang text NOT NULL,
    revision text NOT NULL,
    title text NOT NULL CHECK (btrim(title) <> ''),
    summary text NOT NULL,
    body_html text NOT NULL,
    PRIMARY KEY (on_docs,path,lang)
);

CREATE VIEW public_locale_ready AS
    SELECT s.on_docs,s.path,s.source_lang,t.lang,t.title,t.summary,t.body_html
    FROM public_locale_sources s
    JOIN public_locale_texts t ON t.on_docs=s.on_docs AND t.path=s.path AND t.revision=md5(s.content::text)
    WHERE t.lang<>s.source_lang
    UNION ALL
    SELECT false,'/blog/'||p.slug,p.source_lang,t.lang,t.title,t.excerpt,t.content_html
    FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang<>p.source_lang
    WHERE p.is_published AND p.published_at<=now() AND NOT t.is_ai_translated
    AND NOT EXISTS (
        SELECT 1 FROM public_locale_texts l JOIN public_locale_sources s
            ON s.on_docs=l.on_docs AND s.path=l.path AND md5(s.content::text)=l.revision
        WHERE NOT l.on_docs AND l.path='/blog/'||p.slug AND l.lang=t.lang
    );

CREATE UNIQUE INDEX public_locale_job_revision ON background_jobs
    ((payload->>'host'),(payload->>'path'),(payload->>'lang'),(payload->>'revision'))
    WHERE job_type='translate_public_locale' AND status IN ('queued','running','done');
