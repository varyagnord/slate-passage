ALTER TABLE oss_autopilot_settings
 ADD COLUMN auto_docs boolean NOT NULL DEFAULT false,
 ADD COLUMN copy_prompt text NOT NULL DEFAULT '' CHECK (length(copy_prompt)<=2000);
ALTER TABLE oss_cards
 ADD COLUMN cover_prompt text NOT NULL DEFAULT '',
 ADD COLUMN cover_url text,
 ADD COLUMN ai_started_at timestamptz;
ALTER TABLE oss_cards
 ADD COLUMN art_job uuid,
 ADD COLUMN art_user uuid,
 ADD COLUMN art_prompt text,
 ADD COLUMN art_started timestamptz,
 ADD COLUMN art_failed boolean NOT NULL DEFAULT false;
CREATE INDEX oss_pending_art ON oss_cards(art_started) WHERE art_job IS NOT NULL;
