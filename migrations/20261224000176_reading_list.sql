CREATE TABLE reading_list (
    user_id uuid REFERENCES users ON DELETE CASCADE,
    path text CHECK(length(path) BETWEEN 2 AND 512 AND path ~ '^/[a-zA-Z0-9_/-]+$' AND path NOT LIKE '//%'),
    title text NOT NULL CHECK(length(title) BETWEEN 1 AND 256),
    saved_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id,path)
);
