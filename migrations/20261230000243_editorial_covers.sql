-- Only a specific job may replace a specific cover. Keep the previous selection until success.
ALTER TABLE editorial_letters
 ADD COLUMN art_input bytea,
 ADD COLUMN art_job uuid,
 ADD COLUMN art_nonce uuid NOT NULL DEFAULT gen_random_uuid(),
 ADD COLUMN art_base text NOT NULL DEFAULT '',
 ADD COLUMN art_state text NOT NULL DEFAULT '' CHECK(art_state IN ('','pending','mail','ready','failed','manual')),
 ADD COLUMN max_photo bytea;
CREATE UNIQUE INDEX editorial_art_actions ON editorial_letters(art_nonce) WHERE status='done';
CREATE INDEX editorial_art_waiting ON editorial_letters(id) WHERE art_state='pending';
-- Include outstanding previews of unpublished letters, never override an editor's selection.
UPDATE editorial_letters l SET art_job=b.job,art_state='pending'
 FROM ai_blog_drafts d JOIN blog_art b ON b.draft=d.id
 WHERE d.id=l.draft_id AND l.owner_id=d.author_id AND l.status='done'
 AND d.status='ready' AND d.cover_url='' AND l.encrypted IS NOT NULL;
