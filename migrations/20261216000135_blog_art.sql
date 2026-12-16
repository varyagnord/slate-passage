ALTER TABLE ai_blog_drafts ADD COLUMN cover_url text NOT NULL DEFAULT '';
CREATE TABLE blog_art_worker (
 id boolean PRIMARY KEY DEFAULT true CHECK (id),
 digest bytea NOT NULL CHECK(octet_length(digest)=32),
 seen_at timestamptz
);
CREATE TABLE blog_art (
 draft uuid PRIMARY KEY REFERENCES ai_blog_drafts(id) ON DELETE CASCADE,
 job uuid UNIQUE NOT NULL DEFAULT uuidv7(),
 prompt text NOT NULL CHECK (length(prompt) BETWEEN 8 AND 900),
 queued timestamptz NOT NULL DEFAULT now(),
 lease uuid, until_at timestamptz NOT NULL DEFAULT now(),
 attempts smallint NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 3),
 image bytea CHECK(octet_length(image) BETWEEN 100 AND 2097152),
 finished timestamptz
);
CREATE INDEX blog_art_pending ON blog_art(until_at,queued) WHERE finished IS NULL AND attempts<3;
CREATE INDEX blog_art_expiry ON blog_art(queued);
