-- A running worker reads a snapshot. Queue one further pass if the source changes.
CREATE UNIQUE INDEX catalog_one_queued_index ON background_jobs(job_type)
    WHERE job_type='index_catalog' AND status='queued';
CREATE FUNCTION queue_catalog_reindex() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT FROM ai_settings WHERE settings @> '{"vector":true}') THEN
        INSERT INTO background_jobs(job_type,payload) VALUES ('index_catalog','{}'::jsonb) ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER catalog_index_after_module_change AFTER INSERT OR UPDATE OF title,short_summary,compatible_builds,compatible_php,status
    ON modules FOR EACH STATEMENT EXECUTE FUNCTION queue_catalog_reindex();
CREATE TRIGGER catalog_index_after_page_change AFTER INSERT OR UPDATE OF module_id,title,content_html,is_published,sort_order OR DELETE
    ON module_docs_pages FOR EACH STATEMENT EXECUTE FUNCTION queue_catalog_reindex();
