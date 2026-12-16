-- Append-only history. Concurrent editors compete for the same next revision.
CREATE TABLE distribution_progress (
    item text NOT NULL CHECK (item ~ '^[a-z0-9_-]{1,48}$'),
    revision bigint NOT NULL CHECK (revision > 0),
    phase text NOT NULL CHECK (phase IN ('planned','working','blocked','verified')),
    actor uuid NOT NULL REFERENCES users(id),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (item, revision)
);
