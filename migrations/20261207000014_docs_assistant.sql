CREATE TABLE module_doc_chunks (
    page_id UUID NOT NULL REFERENCES module_docs_pages(id) ON DELETE CASCADE,
    position INT NOT NULL,
    body TEXT NOT NULL,
    keywords TSVECTOR GENERATED ALWAYS AS (to_tsvector('russian'::regconfig, body)) STORED,
    PRIMARY KEY (page_id, position)
);
CREATE INDEX module_doc_chunk_search ON module_doc_chunks USING gin (keywords);

CREATE FUNCTION replace_module_doc_chunks(page UUID, title TEXT, html TEXT, published BOOLEAN)
RETURNS VOID LANGUAGE SQL AS $$
    DELETE FROM module_doc_chunks WHERE page_id=page;
    INSERT INTO module_doc_chunks(page_id,position,body)
    SELECT page,(p-1)/1200,title || E'\n' || substring(txt FROM p FOR 1450)
    FROM (SELECT trim(regexp_replace(regexp_replace(html, '<[^>]*>', ' ', 'g'), '\s+', ' ', 'g')) AS txt) doc
    CROSS JOIN LATERAL generate_series(1, char_length(txt), 1200) AS p
    WHERE published;
$$;

SELECT replace_module_doc_chunks(id,title,content_html,is_published) FROM module_docs_pages;

CREATE UNIQUE INDEX index_docs_queued ON background_jobs ((payload->>'module'))
    WHERE job_type='index_docs' AND status='queued';

CREATE FUNCTION refresh_module_doc_chunks() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    PERFORM replace_module_doc_chunks(NEW.id,NEW.title,NEW.content_html,NEW.is_published);
    IF EXISTS (SELECT 1 FROM ai_settings WHERE settings @> '{"docs":true,"vector":true}') THEN
        INSERT INTO background_jobs(job_type,payload)
        VALUES ('index_docs',jsonb_build_object('module',NEW.module_id))
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER refresh_module_doc_chunks AFTER INSERT OR UPDATE OF title,content_html,is_published
ON module_docs_pages FOR EACH ROW EXECUTE FUNCTION refresh_module_doc_chunks();
