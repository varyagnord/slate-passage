CREATE TABLE ai_settings (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    settings JSONB NOT NULL,
    secret_ciphertext BYTEA
);

CREATE TABLE ai_daily_usage (
    day DATE NOT NULL,
    scope TEXT NOT NULL,
    requests INT NOT NULL,
    token_budget BIGINT NOT NULL,
    PRIMARY KEY (day, scope)
);

CREATE TABLE ai_blog_drafts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    author_id UUID NOT NULL REFERENCES users(id),
    topic TEXT NOT NULL,
    source_lang TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','ready','failed','published')),
    content JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE background_jobs ADD COLUMN lease_until TIMESTAMPTZ;
