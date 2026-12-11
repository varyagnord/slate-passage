CREATE TABLE chat_bridge_channels (
 provider text PRIMARY KEY CHECK(provider IN ('telegram','max')), destination text NOT NULL DEFAULT '',
 group_id bigint, enabled boolean NOT NULL DEFAULT false, generation uuid NOT NULL DEFAULT uuidv7(),
 token_cipher bytea, webhook_hash text, CHECK(NOT enabled OR (group_id IS NOT NULL AND token_cipher IS NOT NULL AND webhook_hash IS NOT NULL))
);
INSERT INTO chat_bridge_channels(provider,destination) VALUES('telegram','https://t.me/miropencart_chat'),('max','');
ALTER TABLE homepage_chat_messages ALTER COLUMN user_id DROP NOT NULL,
 ADD COLUMN external_provider text REFERENCES chat_bridge_channels,
 ADD COLUMN external_author text,
 ADD COLUMN external_group bigint,
 ADD COLUMN external_message text,
 ADD COLUMN attachment text CHECK(attachment IS NULL OR attachment LIKE '/media/images/%'),
 ADD CONSTRAINT chat_message_origin CHECK(
 (user_id IS NOT NULL AND external_provider IS NULL AND external_author IS NULL AND external_group IS NULL AND external_message IS NULL)
 OR (user_id IS NULL AND external_provider IS NOT NULL AND external_group IS NOT NULL AND length(external_author) BETWEEN 1 AND 100 AND length(external_message) BETWEEN 1 AND 180 AND external_author IS NOT NULL AND external_message IS NOT NULL)),
 ADD UNIQUE(external_provider,external_group,external_message);
CREATE TABLE chat_bridge_outbox (
 message_id uuid REFERENCES homepage_chat_messages ON DELETE CASCADE,
 provider text REFERENCES chat_bridge_channels, generation uuid NOT NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','sending','sent','unconfirmed','failed','skipped')),
 attempts integer NOT NULL DEFAULT 0, attempt_at timestamptz, run_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(message_id,provider)
);
CREATE INDEX chat_bridge_ready ON chat_bridge_outbox(run_at,message_id) WHERE state='queued';
CREATE FUNCTION chat_bridge_fanout() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT NEW.is_deleted AND NEW.archive_id IS NULL THEN
  INSERT INTO chat_bridge_outbox(message_id,provider,generation)
  SELECT NEW.id,c.provider,c.generation FROM chat_bridge_channels c WHERE c.enabled AND c.provider IS DISTINCT FROM NEW.external_provider;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER community_chat_fanout AFTER INSERT ON homepage_chat_messages FOR EACH ROW EXECUTE FUNCTION chat_bridge_fanout();
CREATE TABLE chat_bridge_inbox (
 id uuid PRIMARY KEY DEFAULT uuidv7(), provider text REFERENCES chat_bridge_channels, generation uuid NOT NULL,
 group_id bigint NOT NULL, remote_id text NOT NULL, payload bytea NOT NULL, attempts integer NOT NULL DEFAULT 0,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','working','done','failed','skipped')),
 run_at timestamptz NOT NULL DEFAULT now(), UNIQUE(provider,group_id,remote_id)
);
CREATE INDEX chat_bridge_inbox_ready ON chat_bridge_inbox(run_at,id) WHERE state IN ('queued','working');
ALTER TABLE chat_bridge_inbox ADD COLUMN chat_generation bigint NOT NULL;
