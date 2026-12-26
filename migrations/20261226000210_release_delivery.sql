ALTER TABLE module_release_buyer_alerts ADD COLUMN email_claim uuid, ADD COLUMN retry_at timestamptz NOT NULL DEFAULT now(), ADD COLUMN send_attempts integer NOT NULL DEFAULT 0;
ALTER TABLE autopublish_test_runs DROP CONSTRAINT autopublish_test_runs_status_check,
 ADD CONSTRAINT autopublish_test_runs_status_check CHECK (status IN ('queued','ok','failed','skipped')),
 ADD COLUMN outbox_id uuid UNIQUE REFERENCES autopublish_outbox(id) ON DELETE SET NULL;
UPDATE autopublish_test_runs SET status='skipped',error_message='Доставка не подтверждена' WHERE remote_ref LIKE 'queued-test:%';
CREATE FUNCTION update_test_result() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.source_kind='test' AND NEW.status IN ('published','failed','skipped','cancelled') THEN
 UPDATE autopublish_test_runs SET status=CASE WHEN NEW.status='published' AND coalesce(NEW.external_message_id,'')<>'' THEN 'ok' WHEN NEW.status='skipped' THEN 'skipped' ELSE 'failed' END,
 remote_ref=coalesce(NEW.external_message_id,''),error_message=coalesce(NEW.last_error,''),
 latency_ms=least(2147483647,greatest(0,extract(epoch from (clock_timestamp()-created_at))*1000))::int WHERE outbox_id=NEW.id;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER outbox_test_result AFTER UPDATE OF status ON autopublish_outbox FOR EACH ROW EXECUTE FUNCTION update_test_result();
