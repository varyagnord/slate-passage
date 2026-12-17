ALTER TABLE module_reviews ADD COLUMN source_lang text NOT NULL DEFAULT 'ru',
    ADD COLUMN reply_lang text NOT NULL DEFAULT 'ru';
ALTER TABLE exchange_bids ADD COLUMN source_lang text NOT NULL DEFAULT 'ru';

-- Fragments are not separate pages. Apply the same visibility gates on enqueue,
-- before inference and on every read. No private payload in jobs or notifications.
CREATE VIEW community_fragments AS
SELECT false AS on_docs, '/module/'||m.slug||f.anchor||r.id AS path, f.lang AS source_lang,
       jsonb_build_object('title',f.body) AS content, f.changed
FROM module_reviews r JOIN modules m ON m.id=r.module_id
CROSS JOIN LATERAL (VALUES ('#review-',r.source_lang,r.body,r.created_at),
    ('#reply-',r.reply_lang,r.seller_reply,r.seller_replied_at)) f(anchor,lang,body,changed)
WHERE NOT m.is_demo AND m.status='published' AND f.body IS NOT NULL AND btrim(f.body)<>''
UNION ALL
SELECT false,'/exchange/tasks/'||t.slug||'#bid-'||b.id,b.source_lang,
       jsonb_build_object('title',b.pitch),b.created_at
FROM exchange_bids b JOIN exchange_tasks t ON t.id=b.task_id
WHERE t.status='open' AND NOT t.is_private_nda AND t.visible_to_all_at<=now()
  AND NOT b.contact_leak_flagged AND EXISTS(SELECT FROM exchange_settings WHERE id=1 AND enabled);

CREATE OR REPLACE VIEW translated_locale_inputs AS
SELECT * FROM public_locale_page_sources UNION ALL SELECT * FROM public_locale_supplement_sources
UNION ALL SELECT on_docs,path,source_lang,content FROM community_fragments;

CREATE VIEW community_ready AS
SELECT s.path,t.lang,t.title
FROM community_fragments s JOIN public_locale_texts t
  ON NOT t.on_docs AND t.path=s.path AND t.lang<>s.source_lang AND t.revision=md5(s.content::text);

ALTER VIEW public_search_pages RENAME TO public_search_article_pages;
CREATE VIEW public_search_pages AS
WITH fragments AS (
  SELECT split_part(path,'#',1) path,max(changed) changed,
         md5(string_agg(md5(content::text),',' ORDER BY path)) rev
  FROM community_fragments GROUP BY 1
), localized AS (
  SELECT split_part(path,'#',1) path,lang,max(updated_at) changed FROM public_locale_texts
  WHERE NOT on_docs AND path ~ '#(review|reply|bid)-' GROUP BY 1,2
)
SELECT p.on_docs,p.path,p.lang,
  CASE WHEN f.path IS NULL THEN p.revision ELSE md5(p.revision||f.rev||coalesce(extract(epoch FROM l.changed)::text,'')) END revision,
  greatest(p.lastmod,f.changed,l.changed) lastmod
FROM public_search_article_pages p LEFT JOIN fragments f ON NOT p.on_docs AND p.path=f.path
LEFT JOIN localized l ON l.path=f.path AND l.lang=p.lang;

CREATE TABLE locale_memory (
  source_lang text NOT NULL,lang text NOT NULL,digest bytea NOT NULL,
  translated text NOT NULL, saved_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(source_lang,lang,digest)
);
CREATE INDEX locale_memory_age ON locale_memory(saved_at);
CREATE TABLE locale_outbox (
  on_docs boolean NOT NULL,path text NOT NULL,preferred text,queued_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(on_docs,path)
);
CREATE INDEX locale_outbox_due ON locale_outbox(queued_at);
ALTER TABLE background_jobs ADD COLUMN locale_priority smallint NOT NULL DEFAULT 0;
CREATE INDEX jobs_locale_priority ON background_jobs(locale_priority DESC,created_at,id)
  WHERE status IN ('queued','running');

CREATE FUNCTION queue_locale_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE target text; receiver uuid; docs boolean := false;
BEGIN
  CASE TG_TABLE_NAME
  WHEN 'module_reviews' THEN
    SELECT '/module/'||slug,CASE WHEN TG_OP='UPDATE' AND NEW.seller_reply IS DISTINCT FROM OLD.seller_reply
      THEN NEW.author_id ELSE seller_id END INTO target,receiver FROM modules WHERE id=NEW.module_id;
  WHEN 'exchange_bids' THEN
    SELECT '/exchange/tasks/'||slug,buyer_id INTO target,receiver FROM exchange_tasks
    WHERE id=NEW.task_id AND NOT is_private_nda AND status='open' AND visible_to_all_at<=now();
  WHEN 'exchange_tasks' THEN
    IF NOT NEW.is_private_nda AND NEW.status='open' AND NEW.visible_to_all_at<=now() THEN target:='/exchange/tasks/'||NEW.slug; END IF;
  WHEN 'forum_posts' THEN
    SELECT '/forum/'||c.slug||'/'||t.slug,coalesce(p.author_id,t.author_id) INTO target,receiver
    FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id
    LEFT JOIN forum_posts p ON p.topic_id=t.id AND p.id=NEW.reply_to_post_id
    WHERE t.id=NEW.topic_id AND NOT t.hidden AND NOT NEW.hidden;
  WHEN 'forum_topics' THEN
    SELECT '/forum/'||slug||'/'||NEW.slug INTO target FROM forum_categories WHERE id=NEW.category_id AND NOT NEW.hidden;
  WHEN 'blog_post_translations' THEN
    SELECT '/blog/'||slug INTO target FROM blog_posts WHERE id=NEW.post_id AND is_published AND source_lang=NEW.lang;
  WHEN 'blog_posts' THEN IF NEW.is_published THEN target:='/blog/'||NEW.slug; END IF;
  WHEN 'modules' THEN IF NEW.status='published' AND NOT NEW.is_demo THEN target:='/module/'||NEW.slug; END IF;
  WHEN 'site_news' THEN target:='/news/'||NEW.slug;
  WHEN 'module_docs_pages' THEN
    docs:=true;
    SELECT '/'||slug||'/'||NEW.slug INTO target FROM modules WHERE id=NEW.module_id AND NEW.is_published;
  END CASE;
  IF target IS NOT NULL THEN
    INSERT INTO locale_outbox(on_docs,path,preferred) VALUES(docs,target,(SELECT preferred_lang FROM users WHERE id=receiver))
    ON CONFLICT(on_docs,path) DO UPDATE SET preferred=coalesce(excluded.preferred,locale_outbox.preferred);
    PERFORM pg_notify('miro_locale_change','');
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF body,seller_reply,source_lang,reply_lang ON module_reviews FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF summary,title,spec_markdown,status,visible_to_all_at,is_private_nda,source_lang ON exchange_tasks FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF pitch,source_lang,contact_leak_flagged ON exchange_bids FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF title,body_html,hidden,source_lang ON forum_topics FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF body_html,hidden,source_lang ON forum_posts FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF status,title,short_summary,description_html,source_lang ON modules FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF is_published,published_at,source_lang ON blog_posts FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF content_html,title,excerpt ON blog_post_translations FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF title,excerpt,content_html,published_at ON site_news FOR EACH ROW EXECUTE FUNCTION queue_locale_change();
CREATE TRIGGER locale_change AFTER INSERT OR UPDATE OF content_html,title,is_published ON module_docs_pages FOR EACH ROW EXECUTE FUNCTION queue_locale_change();

ALTER TABLE exchange_deal_messages ADD COLUMN source_lang text NOT NULL DEFAULT 'ru';
CREATE TABLE exchange_message_translations (
  message_id uuid NOT NULL REFERENCES exchange_deal_messages ON DELETE CASCADE,
  lang text NOT NULL,translated_body text NOT NULL,PRIMARY KEY(message_id,lang)
);
CREATE TABLE conversation_locale (
  thread_id uuid NOT NULL REFERENCES conversations ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
  lang text NOT NULL, PRIMARY KEY(thread_id,user_id)
);
CREATE VIEW private_locale_inputs AS
 SELECT 'dm'::text kind,m.id,m.source_lang,m.body,coalesce(l.lang,u.preferred_lang) AS lang
 FROM direct_messages m JOIN conversations c ON c.id=m.conversation_id
 JOIN users u ON u.id=CASE m.sender_id WHEN c.buyer_id THEN c.seller_id WHEN c.seller_id THEN c.buyer_id END
 LEFT JOIN conversation_locale l ON l.thread_id=c.id AND l.user_id=u.id
 WHERE NOT u.is_anonymized AND coalesce(l.lang,u.preferred_lang)<>m.source_lang
 UNION ALL
 SELECT 'deal',m.id,m.source_lang,m.body,coalesce(last_msg.source_lang,u.preferred_lang)
 FROM exchange_deal_messages m JOIN exchange_deals d ON d.id=m.deal_id
 JOIN users u ON u.id=CASE m.sender_id WHEN d.buyer_id THEN d.executor_id WHEN d.executor_id THEN d.buyer_id END
 LEFT JOIN LATERAL (SELECT source_lang FROM exchange_deal_messages prev WHERE prev.deal_id=d.id
    AND prev.sender_id=u.id ORDER BY prev.created_at DESC LIMIT 1) last_msg ON true
 WHERE NOT u.is_anonymized AND coalesce(last_msg.source_lang,u.preferred_lang)<>m.source_lang;

CREATE FUNCTION queue_private_locale() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='UPDATE' THEN
   IF TG_TABLE_NAME='direct_messages' THEN DELETE FROM direct_message_translations WHERE message_id=NEW.id;
   ELSE DELETE FROM exchange_message_translations WHERE message_id=NEW.id; END IF;
 END IF;
 INSERT INTO background_jobs(job_type,payload,locale_priority)
 SELECT 'translate_dm',jsonb_build_object('kind',kind,'message_id',id,'revision',md5(body),'target_lang',lang),4
 FROM private_locale_inputs WHERE id=NEW.id AND kind=TG_ARGV[0] ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER private_locale_change AFTER INSERT OR UPDATE OF body,source_lang ON direct_messages
 FOR EACH ROW EXECUTE FUNCTION queue_private_locale('dm');
CREATE TRIGGER private_locale_change AFTER INSERT OR UPDATE OF body,source_lang ON exchange_deal_messages
 FOR EACH ROW EXECUTE FUNCTION queue_private_locale('deal');

-- Private briefs are prepared only for languages of parties to this task.
CREATE TABLE private_task_translations (
  task_id uuid NOT NULL REFERENCES exchange_tasks ON DELETE CASCADE,
  kind text NOT NULL, item_id uuid NOT NULL, lang text NOT NULL, revision text NOT NULL,
  translated_body text NOT NULL, PRIMARY KEY(task_id,kind,item_id,lang)
);
CREATE VIEW private_task_inputs AS
SELECT DISTINCT t.id task_id,x.kind,x.item_id,x.source_lang,x.body,u.preferred_lang lang
FROM exchange_tasks t
JOIN exchange_bids b ON b.task_id=t.id
CROSS JOIN LATERAL (VALUES
 ('title',t.id,t.source_lang,t.title,b.executor_id),
 ('summary',t.id,t.source_lang,t.summary,b.executor_id),
 ('brief',t.id,t.source_lang,t.spec_markdown,b.executor_id),
 ('bid',b.id,b.source_lang,b.pitch,t.buyer_id)
) x(kind,item_id,source_lang,body,recipient)
JOIN users u ON u.id=x.recipient AND NOT u.is_anonymized
WHERE t.is_private_nda AND u.preferred_lang<>x.source_lang AND btrim(x.body)<>''
AND (x.recipient=t.buyer_id OR EXISTS(SELECT FROM exchange_pro_subscriptions s
      WHERE s.seller_id=x.recipient AND s.status='active' AND s.expires_at>now())
     OR EXISTS(SELECT FROM exchange_deals d WHERE d.task_id=t.id AND d.executor_id=x.recipient));

CREATE FUNCTION queue_private_task() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE tid uuid;
BEGIN
 IF TG_TABLE_NAME='exchange_tasks' THEN tid:=NEW.id;
 ELSE tid:=NEW.task_id; END IF;
 IF NOT EXISTS(SELECT FROM exchange_tasks WHERE id=tid AND is_private_nda) THEN
   DELETE FROM private_task_translations WHERE task_id=tid;
   RETURN NEW;
 END IF;
 INSERT INTO background_jobs(job_type,payload,locale_priority)
 SELECT 'translate_dm',jsonb_build_object('kind',i.kind,'message_id',i.item_id,'revision',md5(i.body),'target_lang',i.lang),3
 FROM private_task_inputs i WHERE i.task_id=tid AND NOT EXISTS(
 SELECT FROM private_task_translations r WHERE r.task_id=tid AND r.kind=i.kind AND r.item_id=i.item_id
 AND r.lang=i.lang AND r.revision=md5(i.body))
 ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE UNIQUE INDEX private_locale_pending ON background_jobs(payload)
 WHERE job_type='translate_dm' AND status IN ('queued','running') AND payload ? 'revision';
CREATE TRIGGER private_task_change AFTER INSERT OR UPDATE OF is_private_nda,title,summary,spec_markdown,source_lang ON exchange_tasks
 FOR EACH ROW EXECUTE FUNCTION queue_private_task();
CREATE TRIGGER private_bid_change AFTER INSERT OR UPDATE OF pitch,source_lang ON exchange_bids
 FOR EACH ROW EXECUTE FUNCTION queue_private_task();
