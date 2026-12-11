CREATE TABLE archive_refresh_state (
    source_id uuid PRIMARY KEY REFERENCES modules ON DELETE CASCADE,
    signature text NOT NULL,
    failures integer NOT NULL DEFAULT 0,
    retry_at timestamptz
);

CREATE OR REPLACE FUNCTION queue_archive_refresh() RETURNS void LANGUAGE sql AS $$
    INSERT INTO background_jobs(job_type,payload)
    SELECT 'archive_comparisons','{}'::jsonb
    WHERE (SELECT enabled FROM archive_matching_config)
      AND EXISTS(SELECT 1 FROM modules WHERE status='archived' AND public_archive AND NOT is_demo)
    ON CONFLICT (job_type) WHERE job_type='archive_comparisons' AND status='queued'
    DO UPDATE SET run_after=least(background_jobs.run_after,now())
$$;

CREATE FUNCTION archive_catalog_deleted() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE archive_matching_config SET generation=generation+1;
    PERFORM queue_archive_refresh();
    RETURN NULL;
END $$;
CREATE TRIGGER refresh_archive_deleted AFTER DELETE ON modules
FOR EACH STATEMENT EXECUTE FUNCTION archive_catalog_deleted();
CREATE TRIGGER refresh_archive_model AFTER INSERT OR UPDATE OR DELETE ON ai_settings
FOR EACH STATEMENT EXECUTE FUNCTION archive_catalog_deleted();
SELECT queue_archive_refresh();
