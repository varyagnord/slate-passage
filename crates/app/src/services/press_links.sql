WITH sources AS MATERIALIZED (
 SELECT a.id,a.slug,a.title,ARRAY(SELECT unnest(tsvector_to_array(to_tsvector('russian',a.title||' '||left(a.body,480)))) EXCEPT SELECT unnest(
 ARRAY['opencart','магазин','провер','проверк','модул','товар','верси','работ','нов','сайт'])) AS words
 FROM editorial_sources a
), targets AS MATERIALIZED (
 SELECT kind,id,slug,tsvector_to_array(to_tsvector('russian',body)) words FROM (
 SELECT 'module' kind,id,slug,title||' '||short_summary body FROM modules WHERE status='published' AND NOT is_demo
 UNION ALL SELECT 'forum',id,slug,title FROM forum_topics WHERE NOT hidden
 UNION ALL SELECT 'docs',d.id,m.slug||'/'||d.slug,d.title FROM module_docs_pages d JOIN modules m ON m.id=d.module_id
 WHERE d.is_published AND m.status='published' AND NOT m.is_demo
 UNION ALL SELECT 'article',id,slug,title FROM sources
 ) q
), scored AS (
 SELECT s.id post_id,t.kind,t.id target,
 cardinality(ARRAY(SELECT unnest(s.words) INTERSECT SELECT unnest(t.words)))+
 CASE WHEN pin.post_slug IS NULL THEN 0 ELSE 6 END AS relevance
 FROM sources s JOIN targets t ON t.id<>s.id
 LEFT JOIN press_pins pin ON pin.post_slug=s.slug AND pin.target_slug=t.slug
 WHERE s.words && t.words OR pin.post_slug IS NOT NULL
), ranked AS (
 SELECT *,row_number() OVER(PARTITION BY post_id,kind ORDER BY relevance DESC,target) pos
 FROM scored WHERE relevance>=CASE WHEN kind='article' THEN 2 ELSE 4 END
) SELECT post_id,kind,target,relevance::real AS score FROM ranked WHERE pos<=CASE WHEN kind='article' THEN 3 ELSE 1 END
