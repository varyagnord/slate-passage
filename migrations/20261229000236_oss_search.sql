-- Only public search keys. Revisit the beginning after a new day or a policy change.
CREATE TABLE oss_search_progress (
 phrase text PRIMARY KEY,
 next_page integer NOT NULL CHECK (next_page BETWEEN 1 AND 10),
 policy_version bigint NOT NULL,
 searched_at timestamptz NOT NULL DEFAULT now()
);
