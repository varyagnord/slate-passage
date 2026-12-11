ALTER TABLE promotion_connections ADD COLUMN oauth_attempt bigint NOT NULL DEFAULT 1;
UPDATE promotion_connections SET oauth_attempt = generation;

ALTER TABLE promotion_oauth_state
    ADD COLUMN client_id text,
    ADD COLUMN client_secret bytea,
    ADD COLUMN resource text;

UPDATE promotion_oauth_state state
SET client_id = conn.client_id, client_secret = conn.client_secret, resource = conn.resource
FROM promotion_connections conn
WHERE conn.provider = state.provider;

