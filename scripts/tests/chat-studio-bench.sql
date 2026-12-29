-- Disposable fixture only, no active bridges or real users.
\set ON_ERROR_STOP on
BEGIN;
DO $$ BEGIN
 IF current_database()<>'postgres' OR current_user<>'postgres' OR EXISTS(SELECT FROM chat_bridge_channels WHERE enabled)
 THEN RAISE EXCEPTION 'Isolated fixture required'; END IF;
END $$;
SET LOCAL statement_timeout='15s';
INSERT INTO homepage_chat_messages(user_id,body,created_at)
SELECT (SELECT id FROM users WHERE username='alfa_it'),'Вопрос об установке модуля '||i, now()-make_interval(mins=>i) FROM generate_series(1,50000)i;
ANALYZE homepage_chat_messages;
EXPLAIN (ANALYZE,BUFFERS) SELECT m.id,m.nickname,m.badge,m.handle,m.reply_id,coalesce((SELECT jsonb_object_agg(kind,n) FROM (SELECT kind,count(*) n FROM chat_feedback WHERE msg=m.id and kind<>'report' group by kind) z),'{}') reactions, m.attachment,m.source_lang,m.body FROM chat_public m LEFT JOIN users u ON u.id=m.user_id WHERE m.archive_id IS NULL AND NOT m.is_deleted AND NOT coalesce(u.is_anonymized,false) ORDER BY m.created_at DESC,m.id DESC LIMIT 30;
EXPLAIN (ANALYZE,BUFFERS) SELECT body FROM homepage_chat_messages WHERE user_id=(SELECT id FROM users WHERE username='alfa_it') AND created_at>now()-interval '90 seconds' ORDER BY created_at DESC LIMIT 5;
EXPLAIN (ANALYZE,BUFFERS) SELECT msg FROM chat_review WHERE kind NOT IN ('hold','report') AND due<=now() ORDER BY due LIMIT 1 FOR UPDATE SKIP LOCKED;
EXPLAIN (ANALYZE,BUFFERS) WITH q AS (SELECT websearch_to_tsquery('russian','доставка OR оплата') AS expr), docs AS (SELECT d.module_id,d.slug,left(c.body,460) excerpt,ts_rank(c.keywords,q.expr) score FROM module_doc_chunks c JOIN module_docs_pages d ON d.id=c.page_id CROSS JOIN q WHERE d.is_published AND c.keywords @@ q.expr ORDER BY score DESC LIMIT 12)
    SELECT m.slug,m.title,best.slug,m.compatible_builds,m.compatible_php,best.excerpt FROM modules m CROSS JOIN q LEFT JOIN LATERAL (SELECT * FROM docs WHERE module_id=m.id ORDER BY score DESC LIMIT 1) best ON true WHERE m.status='published' AND NOT m.is_demo AND (best.score IS NOT NULL OR to_tsvector('russian',m.title) @@ q.expr) ORDER BY coalesce(best.score,0)+ts_rank(to_tsvector('russian',m.title),q.expr) DESC,m.slug LIMIT 8;
EXPLAIN (ANALYZE,BUFFERS) SELECT chat_score((SELECT id FROM users WHERE username='alfa_it'),180,1,5,3);
EXPLAIN (ANALYZE,BUFFERS) SELECT id FROM chat_article_sources WHERE created_at>now()-interval '7 days' AND responders>=2 ORDER BY created_at DESC LIMIT 1;
ROLLBACK;
