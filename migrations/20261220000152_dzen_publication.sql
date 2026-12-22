-- Existing exports remain drafts. No retrospective publication on upgrade.
ALTER TABLE blog_posts ADD COLUMN dzen_publish boolean NOT NULL DEFAULT false,
 ADD CONSTRAINT dzen_single_mode CHECK (NOT (dzen_draft AND dzen_publish));
