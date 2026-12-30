-- The preceding selection is another verified media URL, never another image blob.
ALTER TABLE editorial_letters
 ADD COLUMN art_previous text NOT NULL DEFAULT '',
 ADD COLUMN art_reverted boolean NOT NULL DEFAULT false,
 ADD COLUMN art_asked timestamptz,
 ADD COLUMN art_until timestamptz,
 ADD COLUMN art_last_mid text,
 ADD CONSTRAINT editorial_prompt_lifetime CHECK (
   (art_asked IS NULL AND art_until IS NULL) OR
   (art_asked IS NOT NULL AND art_until IS NOT NULL AND art_until > art_asked
     AND art_until <= art_asked + interval '1 hour'));
-- Only one prompt can consume an unquoted response from this owner.
CREATE UNIQUE INDEX editorial_active_prompt ON editorial_letters(owner_id) WHERE art_until IS NOT NULL;
CREATE INDEX editorial_prompt_event ON editorial_letters(max_target,art_last_mid) WHERE art_last_mid IS NOT NULL;
CREATE INDEX editorial_prompt_message ON editorial_letters(max_target,max_mid) WHERE max_mid IS NOT NULL;
CREATE INDEX editorial_art_draft ON editorial_letters(draft_id,art_job) WHERE status='done';
