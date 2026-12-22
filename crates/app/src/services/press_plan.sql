WITH editor AS MATERIALIZED(
 SELECT u.id FROM users u JOIN newsroom n ON n.owner_id=u.id WHERE u.role_code='superadmin' AND NOT u.is_anonymized
 AND NOT EXISTS(SELECT FROM ai_blog_drafts d WHERE d.author_id=u.id AND (d.status='queued' OR d.created_at>now()-interval '1 hour'))
 FOR UPDATE OF u SKIP LOCKED
), due AS (
 SELECT p.author_id,p.topic,p.id plan,NULL::uuid post,'' reason,'' slug
 FROM editorial_plan p JOIN editor e ON p.author_id=e.id CROSS JOIN press_settings s
 WHERE s.plans AND NOT p.archived AND p.post_id IS NULL AND p.draft_id IS NULL AND p.due<=(now() AT TIME ZONE 'Europe/Moscow')::date
 AND NOT EXISTS(SELECT FROM editorial_sources a WHERE similarity(lower(p.topic),lower(a.title))>0.63)
 ORDER BY due,p.id LIMIT 1 FOR UPDATE OF p SKIP LOCKED
), changes AS (
 SELECT p.id,a.title,m.slug,'Обновление модуля '||m.title||' до '||e.version reason
 FROM press_events e JOIN modules m ON m.id=e.module_id AND m.status='published' AND m.current_version=e.version
 JOIN blog_posts p ON p.updated_at<e.created_at JOIN editorial_sources a ON a.id=p.id
 WHERE p.source_lang='ru' AND e.kind='module_release' AND (EXISTS(SELECT FROM blog_post_modules WHERE module_id=m.id AND post_id=p.id)
 OR EXISTS(SELECT FROM press_links WHERE target=m.id AND kind='module' AND post_id=p.id))
 UNION ALL
 (SELECT DISTINCT ON(p.id) p.id,a.title,'',r.product||' '||r.version||' ('||r.published::text||') '||r.url
 FROM editorial_releases r
 JOIN blog_posts p ON p.updated_at < (r.published::timestamp AT TIME ZONE 'Europe/Moscow') AND p.source_lang='ru'
 JOIN editorial_sources a ON a.id=p.id
 CROSS JOIN LATERAL regexp_matches(lower(a.title),'(php|opencart|ocstore)[[:space:]]+([0-9]+(?:[.][0-9]+){0,3})(?:[^0-9.]|$)','g') AS v(branch)
 WHERE r.published BETWEEN (now() AT TIME ZONE 'Europe/Moscow')::date-14 AND (now() AT TIME ZONE 'Europe/Moscow')::date
 AND r.product=v.branch[1] AND (r.version LIKE v.branch[2]||'.%' OR
    (array_length(string_to_array(v.branch[2],'.'),1)>=3 AND split_part(r.version,'.',1)=split_part(v.branch[2],'.',1)
     AND split_part(r.version,'.',2)=split_part(v.branch[2],'.',2) AND string_to_array(r.version,'.')::numeric[]>string_to_array(v.branch[2],'.')::numeric[]))
 ORDER BY p.id,r.published DESC,string_to_array(r.version,'.')::numeric[] DESC)
), task AS (
 SELECT * FROM due UNION ALL
 SELECT e.id,left('Актуализируй статью «'||c.title||'». Проверь применимость изменения. Не приписывай совместимость. '||c.reason,790),NULL,c.id,c.reason,c.slug
 FROM changes c CROSS JOIN editor e CROSS JOIN press_settings s WHERE s.refresh AND NOT EXISTS(SELECT FROM due)
 AND NOT EXISTS(SELECT FROM press_refresh r JOIN ai_blog_drafts d ON d.id=r.draft_id WHERE r.post_id=c.id AND (r.reason=c.reason OR d.created_at>now()-interval '7 days'))
 LIMIT 1
), draft AS (
 INSERT INTO ai_blog_drafts(author_id,topic,source_lang,prompt_version)
 SELECT author_id,topic,'ru',(SELECT max(revision) FROM blog_prompt_versions) FROM task RETURNING id
), attached AS (
 UPDATE editorial_plan SET draft_id=d.id,revision=revision+1 FROM draft d,task t WHERE editorial_plan.id=t.plan
), recorded AS (
 INSERT INTO press_refresh SELECT post,reason,d.id FROM task t,draft d WHERE post IS NOT NULL
)
INSERT INTO background_jobs(job_type,payload)
SELECT 'ai_blog_draft',jsonb_build_object('draft',d.id,'module',slug,'refresh',post) FROM draft d,task t
