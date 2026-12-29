CREATE TABLE chat_policy(singleton boolean primary key default true check(singleton), config jsonb not null default '{}', salt uuid not null default uuidv7());
INSERT INTO chat_policy DEFAULT VALUES;
ALTER TABLE homepage_chat_messages
 ADD COLUMN guardian boolean NOT NULL DEFAULT false,
 ADD COLUMN reply_id uuid REFERENCES homepage_chat_messages ON DELETE SET NULL,
 ADD COLUMN guest_network text,
 DROP CONSTRAINT chat_message_origin,
 ADD CONSTRAINT chat_message_origin CHECK(
 (external_provider IS NULL AND external_author IS NULL AND external_group IS NULL AND external_message IS NULL AND guardian=(user_id IS NULL))
 OR (NOT guardian AND user_id IS NULL AND external_provider IS NOT NULL AND external_group IS NOT NULL AND length(external_author) BETWEEN 1 AND 100 AND length(external_message) BETWEEN 1 AND 180 AND external_author IS NOT NULL AND external_message IS NOT NULL));
CREATE INDEX chat_reply ON homepage_chat_messages(reply_id) WHERE reply_id IS NOT NULL;
CREATE INDEX chat_recent_user ON homepage_chat_messages(user_id,created_at DESC);
CREATE INDEX chat_bot_recent ON homepage_chat_messages(created_at DESC) WHERE guardian;
CREATE UNIQUE INDEX chat_one_answer ON homepage_chat_messages(reply_id) WHERE guardian;
CREATE TABLE chat_guard_events(id uuid PRIMARY KEY DEFAULT uuidv7(),subject uuid REFERENCES users ON DELETE SET NULL, msg uuid REFERENCES homepage_chat_messages ON DELETE SET NULL, actor uuid REFERENCES users ON DELETE SET NULL,reason text NOT NULL,points smallint NOT NULL DEFAULT 0,ts timestamptz NOT NULL DEFAULT now());
CREATE INDEX chat_guard_events_user ON chat_guard_events(subject,ts DESC);
CREATE INDEX chat_guard_events_time ON chat_guard_events(ts);
CREATE TABLE chat_limits(target text PRIMARY KEY, expires timestamptz NOT NULL, reason text NOT NULL);
CREATE INDEX chat_limits_due ON chat_limits(expires);
CREATE TABLE chat_review(msg uuid PRIMARY KEY REFERENCES homepage_chat_messages ON DELETE CASCADE,reason text NOT NULL, kind text NOT NULL CHECK(kind IN ('hold','report','ask','suggest','image','check')),due timestamptz NOT NULL DEFAULT now(),tries int NOT NULL DEFAULT 0);
CREATE INDEX chat_review_ready ON chat_review(due) WHERE kind NOT IN ('hold','report');
CREATE TABLE chat_requests(id uuid PRIMARY KEY DEFAULT uuidv7(),author uuid NOT NULL REFERENCES users ON DELETE CASCADE,body text NOT NULL,ts timestamptz NOT NULL DEFAULT now());
CREATE TABLE chat_feedback(msg uuid REFERENCES homepage_chat_messages ON DELETE CASCADE,author uuid REFERENCES users ON DELETE CASCADE,kind text NOT NULL,PRIMARY KEY(msg,author,kind));
CREATE TABLE chat_aliases(author uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,name text NOT NULL,changed timestamptz NOT NULL DEFAULT now());
CREATE TABLE chat_image_checks(url text PRIMARY KEY,allowed boolean NOT NULL,checked timestamptz NOT NULL DEFAULT now());
CREATE FUNCTION chat_guard_hide() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.is_deleted OR NEW.archive_id IS NOT NULL THEN DELETE FROM chat_review WHERE msg=NEW.id; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER chat_guard_hide AFTER UPDATE OF is_deleted,archive_id ON homepage_chat_messages FOR EACH ROW EXECUTE FUNCTION chat_guard_hide();
CREATE FUNCTION chat_alias(uid uuid) RETURNS text LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT (array['Любознательный','Солнечный','Орбитальный','Деловой','Пушистый','Космический','Звёздный','Вежливый','Асинхронный','Лунный','Мудрый','Реактивный','Находчивый','Уверенный','Спокойный','Счастливый'])[1+get_byte(uuid_send(uid),14)%16]||' '||
 (array['енот','кот','бобр','филин','хомяк','лис','пингвин','сокол','барсук','кит','капибарёнок','кролик','дрозд','ёж','дельфин','тигр'])[1+get_byte(uuid_send(uid),15)%16]
$$;
CREATE VIEW chat_public AS
SELECT m.*,CASE WHEN m.guardian THEN 'Хранитель Мира OpenCart' WHEN u.username='guest_'||u.id THEN coalesce(a.name,chat_alias(u.id))
 WHEN coalesce(u.display_name,m.external_author) ~* '(хранитель|[0-9][^[:alpha:]]*([0-9][^[:alpha:]]*){6}|@|://)' THEN 'Участник'
 ELSE coalesce(u.display_name,m.external_author,'Участник') END AS nickname,
 CASE WHEN m.guardian THEN 'ИИ-модератор' WHEN m.external_provider IS NOT NULL THEN upper(m.external_provider)
 WHEN u.username='guest_'||u.id THEN 'Гость' WHEN u.is_seller AND u.seller_status='approved' THEN 'Автор ✓' ELSE 'Участник' END AS badge,
 md5(p.salt::text||coalesce(m.user_id::text,m.external_provider||m.external_author,'guardian')) AS handle
FROM homepage_chat_messages m CROSS JOIN chat_policy p LEFT JOIN users u ON u.id=m.user_id LEFT JOIN chat_aliases a ON a.author=m.user_id;
