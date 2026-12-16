CREATE TABLE editorial_plan(
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 author_id uuid NOT NULL REFERENCES users(id),
 topic text NOT NULL CHECK (char_length(btrim(topic)) BETWEEN 4 AND 300),
 due date NOT NULL,
 revision bigint NOT NULL DEFAULT 1,
 draft_id uuid UNIQUE REFERENCES ai_blog_drafts(id) ON DELETE SET NULL,
 post_id uuid UNIQUE REFERENCES blog_posts(id) ON DELETE SET NULL,
 archived boolean NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX editorial_open_topic ON editorial_plan(author_id,lower(btrim(topic))) WHERE NOT archived AND post_id IS NULL;
CREATE INDEX editorial_upcoming ON editorial_plan(author_id,due,id) WHERE NOT archived AND post_id IS NULL;

CREATE TABLE editorial_daily(
 day date NOT NULL DEFAULT ((now() AT TIME ZONE 'Europe/Moscow')::date),
 kind text NOT NULL CHECK(kind IN ('view','end','module','search')),
 subject text NOT NULL CHECK(char_length(subject) BETWEEN 1 AND 160),
 hits bigint NOT NULL DEFAULT 1,
 PRIMARY KEY(day,kind,subject)
);
-- Optional pgvector extension. Deployments without it can still run the planner.
CREATE TABLE editorial_vectors(
 object_id uuid PRIMARY KEY,
 model text NOT NULL,
 fingerprint text NOT NULL,
 embedding real[] NOT NULL CHECK(cardinality(embedding) BETWEEN 1 AND 4096)
);
CREATE VIEW editorial_sources AS
 SELECT p.id, p.slug,t.title,left(t.title||E'\n'||coalesce(t.excerpt,'')||E'\n'||regexp_replace(t.content_html,'<[^>]*>',' ','g'),1800) AS body
 FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
 WHERE p.is_published AND p.published_at<=now();
CREATE UNIQUE INDEX editorial_single_sync ON background_jobs(job_type) WHERE job_type='editorial_index' AND status IN ('queued','running');
