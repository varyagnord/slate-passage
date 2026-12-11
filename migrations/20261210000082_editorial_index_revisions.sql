-- Include visible editorial data in sitemap and IndexNow revisions. Preserve language isolation.
DO $$
BEGIN
    IF to_regclass('public_search_base_pages') IS NULL THEN
        ALTER VIEW public_search_pages RENAME TO public_search_base_pages;
    END IF;
END $$;
CREATE OR REPLACE VIEW public_search_pages AS
SELECT p.on_docs, p.path, p.lang,
       CASE WHEN e.module_id IS NULL THEN p.revision ELSE
         md5(p.revision || jsonb_build_array(e.search_title,e.search_description,e.faq)::text)
       END AS revision,
       greatest(p.lastmod,e.updated_at) AS lastmod
FROM public_search_base_pages p
LEFT JOIN modules m ON NOT p.on_docs AND p.path='/module/'||m.slug
LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=p.lang;
