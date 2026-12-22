-- A community credential must never be used by the wall publisher.
CREATE TABLE vk_community (
 group_id bigint PRIMARY KEY CHECK(group_id>0),
 ciphertext bytea NOT NULL,
 updated_at timestamptz NOT NULL DEFAULT now()
);
