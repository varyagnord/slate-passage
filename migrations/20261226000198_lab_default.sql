-- Append-only history for the shared fallback. More specific rules keep priority.
CREATE TABLE lab_default_history(
 id uuid PRIMARY KEY DEFAULT uuidv7(),
 mode text NOT NULL CHECK(mode IN ('advisory','review','off')),
 actor uuid NOT NULL REFERENCES users, changed_at timestamptz NOT NULL DEFAULT now(),
 reason text NOT NULL CHECK(length(btrim(reason)) BETWEEN 5 AND 320)
);
CREATE FUNCTION lab_default_mode() RETURNS text LANGUAGE sql STABLE AS $$
 SELECT coalesce((SELECT mode FROM lab_default_history ORDER BY id DESC LIMIT 1),'advisory')
$$;
CREATE OR REPLACE FUNCTION release_lab_mode(mid uuid) RETURNS text LANGUAGE sql STABLE AS $$
 SELECT coalesce((SELECT lab_mode FROM effective_release_rule WHERE module_id=mid),lab_default_mode())
$$;
