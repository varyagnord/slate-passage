-- Existing public tasks predate the language selector.
ALTER TABLE exchange_tasks ADD COLUMN source_lang text NOT NULL DEFAULT 'ru';
CREATE INDEX exchange_public_locale_due ON exchange_tasks(visible_to_all_at,slug)
    WHERE status='open' AND NOT is_private_nda;
CREATE INDEX locale_failed_recent ON background_jobs
    ((payload->>'host'),(payload->>'path'),(payload->>'lang'),(payload->>'revision'),created_at DESC)
    WHERE job_type='translate_public_locale' AND status='failed';

CREATE OR REPLACE VIEW public_locale_sources AS
    SELECT false AS on_docs, '/module/'||m.slug AS path, 'ru'::text AS source_lang,
           jsonb_build_object('title',m.title,'summary',m.short_summary,'html',m.description_html) AS content
    FROM modules m
    WHERE NOT m.is_demo AND (
        m.status='published'
        OR (
            m.status='archived' AND m.public_archive AND NOT EXISTS (
                SELECT 1 FROM module_alternatives ma
                WHERE ma.source_id=m.id AND ma.decision='successor'
            )
        )
    )
    UNION ALL
    SELECT false,'/catalog/'||c.slug,'ru',jsonb_build_object('title',c.name_ru,'summary',c.description)
    FROM categories c WHERE c.published AND EXISTS (
        SELECT 1 FROM modules m WHERE m.status='published' AND NOT m.is_demo AND
        (m.category_id=c.id OR EXISTS (SELECT 1 FROM module_extra_categories x WHERE x.module_id=m.id AND x.category_id=c.id)))
    UNION ALL
    SELECT false,'/authors/'||u.author_slug,'ru',
           jsonb_build_object('title',u.display_name,'summary',u.bio)
    FROM users u
    WHERE u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized AND nullif(btrim(u.author_slug),'') IS NOT NULL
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
    FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id JOIN forum_categories c ON c.id=t.category_id WHERE NOT p.hidden AND NOT t.hidden
    UNION ALL SELECT false,'/exchange/tasks/'||t.slug,t.source_lang,
        jsonb_build_object('title',t.title,'summary',t.summary,'fields',
            jsonb_build_object('brief',coalesce(nullif(t.spec_markdown,t.summary),'')))
    FROM exchange_tasks t
    WHERE t.status='open' AND NOT t.is_private_nda AND t.visible_to_all_at<=now()
      AND EXISTS(SELECT FROM exchange_settings WHERE id=1 AND enabled);

-- Reply fragments are not separate canonical pages. Include edits, removals
-- and newly translated replies in the revision of the parent topic.
CREATE OR REPLACE VIEW public_search_pages AS
WITH replies AS (
    SELECT '/forum/'||c.slug||'/'||t.slug AS path,
           max(greatest(p.created_at,p.edited_at)) AS updated,
           md5(jsonb_build_array(count(*),max(extract(epoch FROM p.created_at)),max(extract(epoch FROM p.edited_at)),count(*) FILTER(WHERE p.is_solution))::text) AS revision
    FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id
    JOIN forum_categories c ON c.id=t.category_id
    WHERE NOT t.hidden AND NOT p.hidden GROUP BY c.slug,t.slug
), translated AS (
    SELECT split_part(path,'#',1) AS path,lang,max(updated_at) AS updated
    FROM public_locale_texts WHERE NOT on_docs AND path LIKE '/forum/%#post-%'
    GROUP BY 1,2
)
SELECT p.on_docs,p.path,p.lang,
       CASE WHEN e.module_id IS NOT NULL THEN
          md5(p.revision || jsonb_build_array(e.search_title,e.search_description,e.faq)::text)
          WHEN r.path IS NOT NULL THEN md5(p.revision||r.revision||coalesce(extract(epoch FROM l.updated)::text,''))
          WHEN x.id IS NOT NULL THEN md5(p.revision||extract(epoch FROM x.updated_at)::text)
          ELSE p.revision END AS revision,
       greatest(p.lastmod,e.updated_at,r.updated,l.updated,x.updated_at,x.visible_to_all_at) AS lastmod
FROM public_search_base_pages p
LEFT JOIN modules m ON NOT p.on_docs AND p.path='/module/'||m.slug
LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=p.lang
LEFT JOIN replies r ON NOT p.on_docs AND r.path=p.path
LEFT JOIN translated l ON l.path=r.path AND l.lang=p.lang
LEFT JOIN exchange_tasks x ON NOT p.on_docs AND p.path LIKE '/exchange/tasks/%' AND x.slug=split_part(p.path,'/',4);
