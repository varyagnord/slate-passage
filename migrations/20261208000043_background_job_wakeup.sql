CREATE FUNCTION notify_background_job() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status = 'queued' THEN
        IF TG_OP = 'INSERT' THEN
            PERFORM pg_notify('miropencart_background_jobs', '');
        ELSIF OLD.status IS DISTINCT FROM NEW.status
              OR OLD.run_after IS DISTINCT FROM NEW.run_after THEN
            PERFORM pg_notify('miropencart_background_jobs', '');
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER background_job_wakeup
    AFTER INSERT OR UPDATE OF status, run_after ON background_jobs
    FOR EACH ROW EXECUTE FUNCTION notify_background_job();

CREATE INDEX idx_jobs_running_lease ON background_jobs (lease_until)
    WHERE status = 'running';
