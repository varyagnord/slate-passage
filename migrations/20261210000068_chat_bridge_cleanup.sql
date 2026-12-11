-- A moderator's decision also applies to deliveries still waiting in the local queue.
CREATE FUNCTION chat_bridge_cancel_hidden() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE chat_bridge_outbox SET state='skipped' WHERE message_id=NEW.id AND state='queued';
 RETURN NULL;
END $$;
CREATE TRIGGER community_chat_cancel_hidden AFTER UPDATE OF is_deleted,archive_id ON homepage_chat_messages
 FOR EACH ROW WHEN ((NEW.is_deleted OR NEW.archive_id IS NOT NULL) AND NOT OLD.is_deleted AND OLD.archive_id IS NULL)
 EXECUTE FUNCTION chat_bridge_cancel_hidden();

CREATE FUNCTION chat_bridge_retire_channel() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE chat_bridge_outbox SET state='skipped' WHERE provider=OLD.provider AND generation=OLD.generation AND state='queued';
 UPDATE chat_bridge_inbox SET state='skipped',payload=''::bytea WHERE provider=OLD.provider AND generation=OLD.generation AND state IN ('queued','working','failed');
 RETURN NULL;
END $$;
CREATE TRIGGER community_chat_retire_channel AFTER UPDATE OF generation ON chat_bridge_channels
 FOR EACH ROW WHEN (OLD.generation <> NEW.generation) EXECUTE FUNCTION chat_bridge_retire_channel();

CREATE FUNCTION chat_bridge_retire_history() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE chat_bridge_inbox SET state='skipped',payload=''::bytea WHERE chat_generation<NEW.generation AND state IN ('queued','working','failed');
 RETURN NULL;
END $$;
CREATE TRIGGER community_chat_retire_history AFTER UPDATE OF generation ON homepage_chat_generation
 FOR EACH ROW WHEN (NEW.generation>OLD.generation) EXECUTE FUNCTION chat_bridge_retire_history();
UPDATE chat_bridge_outbox o SET state='skipped' FROM homepage_chat_messages m,chat_bridge_channels c
 WHERE o.state='queued' AND c.provider=o.provider AND o.message_id=m.id
 AND (m.archive_id IS NOT NULL OR m.is_deleted OR o.generation<>c.generation);
UPDATE chat_bridge_inbox i SET state='skipped',payload=''::bytea FROM chat_bridge_channels c,homepage_chat_generation g
 WHERE i.state IN ('queued','working','failed') AND c.provider=i.provider AND (i.generation<>c.generation OR i.chat_generation<g.generation);
