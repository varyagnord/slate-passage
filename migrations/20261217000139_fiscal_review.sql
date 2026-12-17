CREATE TABLE fiscal_review (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    job uuid NOT NULL REFERENCES mspos_jobs(id),
    owner_id uuid NOT NULL REFERENCES users(id),
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 12 AND 500),
    problem text NOT NULL CHECK (problem IN ('missing','wrong','duplicate')),
    snapshot jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    reviewed_at timestamptz,
    dismissed_at timestamptz,
    CHECK (reviewed_at IS NULL OR dismissed_at IS NULL)
);
CREATE UNIQUE INDEX fiscal_review_open ON fiscal_review(job) WHERE dismissed_at IS NULL;
CREATE INDEX fiscal_review_history ON fiscal_review(created_at DESC);
CREATE INDEX mspos_review_recent ON mspos_jobs(created_at DESC);

CREATE TABLE fiscal_ofd_check (
    job uuid PRIMARY KEY REFERENCES mspos_jobs(id),
    checked_at timestamptz NOT NULL DEFAULT now(),
    result text NOT NULL CHECK (result IN ('matched','different','absent'))
);
