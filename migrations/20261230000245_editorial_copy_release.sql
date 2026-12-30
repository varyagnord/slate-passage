-- Only deliveries accepted after an explicit opt-in can carry a release revision.
ALTER TABLE editorial_mailbox ADD COLUMN copy_since timestamptz;
ALTER TABLE editorial_letters
 ADD COLUMN copy_revision bigint,
 ADD COLUMN copy_digest text,
 ADD COLUMN released_news uuid REFERENCES site_news(id) ON DELETE SET NULL,
 ADD CONSTRAINT copy_release_source CHECK (copy_revision IS NULL OR
   (copy_digest IS NOT NULL AND released_news IS NULL AND copy_revision > 0));
-- A retry or a changed Message-ID cannot release the same material twice.
CREATE UNIQUE INDEX editorial_copy_once ON editorial_letters(owner_id,copy_digest)
 WHERE copy_digest IS NOT NULL;
CREATE INDEX editorial_news_link ON editorial_letters(released_news)
 WHERE released_news IS NOT NULL;
