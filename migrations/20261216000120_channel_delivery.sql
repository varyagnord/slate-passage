ALTER TABLE site_news ADD COLUMN publish_vk boolean NOT NULL DEFAULT false;
ALTER TABLE autopublish_channels DROP CONSTRAINT autopublish_channels_provider_check,
 ADD CHECK (provider IN ('telegram','max','vk','dzen_rss'));
ALTER TABLE autopublish_outbox DROP CONSTRAINT autopublish_outbox_status_check,
 ADD CHECK (status IN ('queued','sending','published','failed','skipped','cancelled','unknown')),
 ADD COLUMN verified_by uuid REFERENCES users(id),
 ADD COLUMN verified_at timestamptz;
CREATE INDEX autopublish_unknown ON autopublish_outbox (created_at DESC,id DESC) WHERE status='unknown';
