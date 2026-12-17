CREATE TABLE dm_files (
 id uuid PRIMARY KEY,
 message_id uuid NOT NULL UNIQUE REFERENCES direct_messages(id) ON DELETE CASCADE,
 sender_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 created_at timestamptz NOT NULL DEFAULT now(),
 is_image boolean NOT NULL,
 payload bytea NOT NULL CHECK(octet_length(payload) BETWEEN 1 AND 1048576)
);
CREATE TABLE dm_mutes (
 conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 PRIMARY KEY(conversation_id,user_id)
);
CREATE INDEX dm_file_sender_time ON dm_files(sender_id,created_at DESC);

-- Sparse index of staff interventions. Keep deletions consistent through the message FK.
CREATE TABLE dm_support_messages (
 conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 message_id uuid NOT NULL REFERENCES direct_messages(id) ON DELETE CASCADE,
 PRIMARY KEY (conversation_id,message_id)
);
CREATE UNIQUE INDEX dm_support_message_id ON dm_support_messages(message_id);
CREATE FUNCTION dm_record_intervention() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO dm_support_messages (conversation_id,message_id)
 SELECT c.id,NEW.id FROM conversations c
 WHERE c.id=NEW.conversation_id AND NEW.sender_id NOT IN (c.buyer_id,c.seller_id);
 RETURN NEW;
END $$;
CREATE TRIGGER dm_intervention AFTER INSERT ON direct_messages
 FOR EACH ROW EXECUTE FUNCTION dm_record_intervention();
INSERT INTO dm_support_messages(conversation_id,message_id)
 SELECT c.id,d.id FROM direct_messages d JOIN conversations c ON d.conversation_id=c.id
 WHERE d.sender_id NOT IN(c.buyer_id,c.seller_id) ON CONFLICT DO NOTHING;
