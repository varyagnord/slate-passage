-- Only explicit editorial decisions affect reputation. Reports and model
-- suspicions do not. Each message has at most one reversible decision.
CREATE TABLE chat_ratings (
 msg uuid PRIMARY KEY REFERENCES homepage_chat_messages ON DELETE CASCADE,
 actor uuid NOT NULL REFERENCES users,
 rating smallint NOT NULL CHECK (rating IN (-1,1)),
 decided timestamptz NOT NULL DEFAULT now()
);

-- The date of the message, not the last click, bounds the rolling window.
-- A voter can reward an author once per Moscow day across all emoji.
CREATE FUNCTION chat_score(member uuid, days_back int, weight int, bonus int, deduction int)
RETURNS bigint LANGUAGE sql STABLE STRICT AS $$
 WITH recent AS MATERIALIZED (
 SELECT id, (created_at AT TIME ZONE 'Europe/Moscow')::date AS day, is_deleted
 FROM homepage_chat_messages WHERE user_id=member AND NOT guardian
 AND created_at>=now()-make_interval(days=>days_back)
 )
 SELECT (SELECT count(DISTINCT (f.author,r.day))*weight FROM recent r
 JOIN chat_feedback f ON f.msg=r.id JOIN users u ON u.id=f.author
 WHERE NOT r.is_deleted AND f.author<>member AND f.kind IN ('👍','❤️','💡','🔥','✅')
 AND u.email_verified_at IS NOT NULL AND NOT u.is_anonymized
 AND u.username<>'guest_'||u.id)
 + (SELECT coalesce(sum(CASE WHEN rating=-1 THEN -deduction
 WHEN NOT r.is_deleted THEN bonus ELSE 0 END),0)
 FROM recent r JOIN chat_ratings a ON a.msg=r.id)
$$;

CREATE TABLE chat_articles (
 root uuid PRIMARY KEY REFERENCES homepage_chat_messages ON DELETE CASCADE,
 draft uuid UNIQUE REFERENCES ai_blog_drafts ON DELETE SET NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','running','ready','failed','skipped')),
 manual boolean NOT NULL DEFAULT false,
 queued_at timestamptz NOT NULL DEFAULT now(),
 claim uuid, started timestamptz, note text NOT NULL DEFAULT ''
);
CREATE INDEX chat_articles_recent ON chat_articles(queued_at DESC);
CREATE INDEX chat_articles_pending ON chat_articles(queued_at) WHERE state='queued';
CREATE INDEX chat_threads_active ON homepage_chat_messages(created_at DESC)
 WHERE reply_id IS NULL AND NOT guardian AND NOT is_deleted AND archive_id IS NULL AND user_id IS NOT NULL;

-- Only direct human replies are counted for automatic admission.
CREATE VIEW chat_article_sources AS
SELECT m.id,m.created_at,
 (SELECT count(DISTINCT r.user_id) FROM homepage_chat_messages r
 WHERE r.reply_id=m.id AND NOT r.is_deleted AND NOT r.guardian AND r.archive_id IS NULL
 AND r.user_id<>m.user_id AND NOT EXISTS(SELECT FROM chat_review WHERE msg=r.id)) responders
FROM homepage_chat_messages m
WHERE m.reply_id IS NULL AND NOT m.guardian AND NOT m.is_deleted AND m.archive_id IS NULL
 AND m.user_id IS NOT NULL AND length(m.body)>=12
 AND NOT EXISTS(SELECT FROM chat_review WHERE msg=m.id AND kind NOT IN ('ask','suggest'));

CREATE TABLE chat_article_quota (
 day date PRIMARY KEY, attempts integer NOT NULL CHECK(attempts>0)
);
