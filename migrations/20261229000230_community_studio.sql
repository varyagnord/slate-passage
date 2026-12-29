CREATE TABLE oss_backgrounds(image uuid PRIMARY KEY REFERENCES media_images(id),label text NOT NULL CHECK(length(label) BETWEEN 1 AND 60),topic text NOT NULL,added timestamptz NOT NULL DEFAULT now());
ALTER TABLE oss_cards ADD COLUMN backdrop text;
ALTER TABLE chat_guard_events ADD COLUMN category text NOT NULL DEFAULT 'general', ADD COLUMN confidence real;
CREATE INDEX chat_subject_rules ON chat_guard_events(subject,ts DESC) WHERE points>0;
CREATE INDEX chat_paid_buyers ON orders(buyer_id) WHERE paid_at IS NOT NULL;
CREATE TABLE chat_ai_usage(id uuid PRIMARY KEY,ts timestamptz DEFAULT now(),purpose text NOT NULL, reserved bigint NOT NULL, used bigint);
CREATE INDEX chat_usage_recent ON chat_ai_usage(ts);
CREATE TABLE chat_summaries(day date PRIMARY KEY, summary text NOT NULL, created timestamptz DEFAULT now());
CREATE OR REPLACE VIEW chat_public AS
SELECT m.*,CASE WHEN m.guardian THEN 'Хранитель Мира OpenCart' WHEN u.username='guest_'||u.id THEN coalesce(a.name,chat_alias(u.id))
 WHEN coalesce(u.display_name,m.external_author) ~* '(хранитель|[0-9][^[:alpha:]]*([0-9][^[:alpha:]]*){6}|@|://)' THEN 'Участник'
 ELSE coalesce(u.display_name,m.external_author,'Участник') END AS nickname,
 CASE WHEN m.guardian THEN 'ИИ-модератор' WHEN m.external_provider IS NOT NULL THEN upper(m.external_provider)
 WHEN u.username='guest_'||u.id THEN 'Гость' WHEN u.role_code='superadmin' THEN 'Команда' WHEN u.is_seller AND u.seller_status='approved' THEN 'Автор ✓' WHEN EXISTS(SELECT FROM orders o WHERE o.buyer_id=u.id AND o.paid_at IS NOT NULL) THEN 'Покупатель' ELSE 'Участник' END AS badge,
 md5(p.salt::text||coalesce(m.user_id::text,m.external_provider||m.external_author,'guardian')) AS handle
FROM homepage_chat_messages m CROSS JOIN chat_policy p LEFT JOIN users u ON u.id=m.user_id LEFT JOIN chat_aliases a ON a.author=m.user_id;
