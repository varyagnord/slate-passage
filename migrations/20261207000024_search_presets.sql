CREATE FUNCTION catalog_search_preset(builds text[], free boolean, preset text)
RETURNS boolean LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE preset
        WHEN 'oc4' THEN builds && ARRAY['oc40','oc41']
        WHEN 'ocstore3' THEN 'ocstore30' = ANY(builds)
        WHEN 'free' THEN free
        ELSE true
    END
$$;

CREATE INDEX module_docs_suggestions_text_idx ON module_docs_pages
    USING gin (to_tsvector('russian', title || ' ' || content_html)) WHERE is_published;
CREATE INDEX module_docs_suggestions_title_idx ON module_docs_pages
    USING gin (lower(title) gin_trgm_ops) WHERE is_published;
