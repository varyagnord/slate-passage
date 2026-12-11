ALTER TABLE media_images ADD COLUMN filmstrip_widths integer[];
CREATE FUNCTION first_docs_chapter(module_key uuid, module_slug text, locale text) RETURNS text
LANGUAGE sql STABLE AS $$
 SELECT d.slug FROM module_docs_pages d
 WHERE d.module_id=module_key AND d.is_published
 ORDER BY (locale <> 'ru' AND EXISTS (SELECT 1 FROM public_locale_ready r WHERE r.on_docs
   AND r.path='/'||module_slug||'/'||d.slug AND r.lang=locale)) DESC,d.sort_order,d.slug LIMIT 1
$$;
