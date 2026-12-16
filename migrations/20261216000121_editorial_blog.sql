CREATE TABLE blog_prompt_versions (
 revision bigint PRIMARY KEY CHECK(revision>0),
 instructions text NOT NULL CHECK(char_length(btrim(instructions)) BETWEEN 1 AND 6000),
 actor uuid NOT NULL REFERENCES users(id),
 created_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE ai_blog_drafts ADD COLUMN prompt_version bigint REFERENCES blog_prompt_versions(revision);
ALTER TABLE blog_posts ADD COLUMN dzen_draft boolean NOT NULL DEFAULT false;
CREATE INDEX blog_dzen_latest ON blog_posts(published_at DESC,id DESC) WHERE is_published AND dzen_draft;
