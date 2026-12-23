SET LOCAL lock_timeout = '3s';
-- 6. STORED generated columns для устранения PL/pgSQL и to_tsvector на горячем пути
-- -----------------------------------------------------------------------------
ALTER TABLE module_match_profiles
    ADD COLUMN IF NOT EXISTS match_slug text
    GENERATED ALWAYS AS (seo_transliterate_slug(integration, task)) STORED;

CREATE INDEX IF NOT EXISTS idx_module_match_profiles_match_slug_cover
    ON module_match_profiles (match_slug, module_id)
    INCLUDE (integration, task);

CREATE INDEX IF NOT EXISTS idx_module_match_profiles_task_cover
    ON module_match_profiles (task, module_id)
    INCLUDE (integration, match_slug);

ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS search_doc tsvector
    GENERATED ALWAYS AS (to_tsvector('russian', title || ' ' || short_summary)) STORED;

CREATE INDEX IF NOT EXISTS idx_modules_search_doc_gin
    ON modules USING gin (search_doc)
    WHERE status = 'published' AND NOT is_demo;

-- -----------------------------------------------------------------------------
-- 7. Покрывающие частичные индексы для LATERAL JOIN каталога (цена и первая глава доков)
-- -----------------------------------------------------------------------------
CREATE INDEX IF NOT EXISTS idx_module_docs_pages_first_chapter_cover
    ON module_docs_pages (module_id, sort_order ASC, slug ASC)
    WHERE is_published;

CREATE INDEX IF NOT EXISTS idx_module_timed_discounts_active_cover
    ON module_timed_discounts (module_id)
    INCLUDE (fixed_unit_kopecks, discount_percent, active_period)
    WHERE enabled;

-- -----------------------------------------------------------------------------
-- 8. Недостающие GIN-триграммные индексы (подсказки форума, услуги Биржи, переводы)
-- -----------------------------------------------------------------------------
CREATE INDEX IF NOT EXISTS idx_exchange_fixed_services_title_trgm
    ON exchange_fixed_services USING gin (lower(title) gin_trgm_ops)
    WHERE active;

CREATE INDEX IF NOT EXISTS idx_exchange_fixed_services_desc_trgm
    ON exchange_fixed_services USING gin (lower(description) gin_trgm_ops)
    WHERE active;

CREATE OR REPLACE FUNCTION exchange_task_synergy_graph(
    target_category text,
    target_oc text,
    query_text text
)
RETURNS TABLE(
    node_kind text,
    entity_id uuid,
    slug text,
    title text,
    subtitle text,
    price_kopecks bigint,
    relevance real
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
WITH RECURSIVE clean AS (
    SELECT NULLIF(trim(query_text), '') AS q,
           NULLIF(lower(trim(query_text)), '') AS ql,
           NULLIF(trim(target_oc), '') AS oc,
           NULLIF(trim(target_category), '') AS cat
),
seed_modules AS (
    SELECT m.id, m.slug, m.title, m.short_summary, m.price_kopecks,
           (
               ts_rank_cd(m.search_doc, websearch_to_tsquery('russian', c.q)) * 3.0
               + similarity(lower(m.title), c.ql) * 2.0
               + CASE WHEN c.oc IS NOT NULL AND exists(SELECT 1 FROM unnest(m.compatible_builds) b WHERE c.oc ILIKE '%' || b || '%') THEN 0.5 ELSE 0.0 END
               + LEAST(m.sales_count, 50)::real * 0.01
           )::real AS rel
    FROM modules m, clean c
    WHERE c.q IS NOT NULL
      AND m.status = 'published'
      AND NOT m.is_demo
      AND (
          m.search_doc @@ websearch_to_tsquery('russian', c.q)
          OR m.title % c.q
          OR m.title ILIKE '%' || c.q || '%'
          OR m.short_summary ILIKE '%' || c.q || '%'
      )
    ORDER BY rel DESC, m.sales_count DESC,m.id
    LIMIT 4
),
edges AS NOT MATERIALIZED (
    SELECT from_module_id AS src, to_module_id AS dst, note, relation_type FROM module_relations
    UNION ALL
    SELECT to_module_id, from_module_id, note, relation_type FROM module_relations
    WHERE relation_type IN ('recommended_with','conflicts_with')
),
blocked AS (
    SELECT e.dst FROM edges e JOIN seed_modules sm ON sm.id=e.src
    WHERE e.relation_type='conflicts_with'
    UNION SELECT id FROM seed_modules
),
walk(id,path,depth,rel,note) AS (
    SELECT id, ARRAY[id], 0, rel, ''::text FROM seed_modules
    UNION ALL
    SELECT step.dst, array_append(w.path,step.dst), w.depth+1,
           (w.rel * CASE WHEN step.relation_type='requires' THEN 0.75 ELSE 0.6 END)::real,
           CASE WHEN w.depth=0 THEN step.note ELSE '' END
    FROM walk w
    CROSS JOIN LATERAL (
        SELECT e.dst, e.relation_type, e.note
        FROM edges e JOIN modules m ON m.id=e.dst
        WHERE e.src=w.id AND e.relation_type IN ('requires','recommended_with')
          AND m.status='published' AND NOT m.is_demo
          AND NOT e.dst=ANY(w.path)
          AND NOT EXISTS (SELECT FROM blocked b WHERE b.dst=e.dst)
          AND NOT EXISTS (SELECT FROM edges x WHERE x.src=w.id AND x.dst=e.dst AND x.relation_type='conflicts_with')
        ORDER BY (e.relation_type='requires') DESC, m.sales_count DESC,e.dst,e.note
        LIMIT 8
    ) step
    WHERE w.depth < 2
),
neighbor_modules AS (
    SELECT m.id,m.slug,m.title,coalesce(nullif(w.note,''),m.short_summary) AS short_summary,
           m.price_kopecks,w.rel
    FROM (SELECT DISTINCT ON (id) id,rel,note,depth FROM walk WHERE depth>0
          ORDER BY id,rel DESC,depth,path,note) w JOIN modules m ON m.id=w.id
    ORDER BY w.rel DESC,w.depth,m.id
    LIMIT 2
),
fixed_packages AS (
    SELECT s.id, s.slug, s.title,
           coalesce(u.display_name, 'Автор OpenCart') AS subtitle,
           s.price_kopecks,
           (COALESCE(sm.rel, 0.4) * 0.85 + LEAST(s.orders_count, 20)::real * 0.02)::real AS rel
    FROM exchange_fixed_services s
    JOIN users u ON u.id = s.author_id
    LEFT JOIN seed_modules sm ON sm.id = s.module_id
    CROSS JOIN clean c
    WHERE s.active = true AND (s.module_id IS NULL OR EXISTS (SELECT FROM modules m WHERE m.id=s.module_id AND m.status='published' AND NOT m.is_demo))
      AND (
          sm.id IS NOT NULL
          OR (c.ql IS NOT NULL AND (lower(s.title) LIKE '%' || c.ql || '%' OR lower(s.description) LIKE '%' || c.ql || '%'))
      )
    ORDER BY rel DESC, s.orders_count DESC,s.id
    LIMIT 3
),
solved_threads AS (
    SELECT t.id,
           '/forum/' || cat.slug || '/' || t.slug AS slug,
           t.title,
           'Решённая тема · ' || t.oc_build AS subtitle,
           0::bigint AS price_kopecks,
           (ts_rank_cd(t.search_doc, plainto_tsquery('simple', c.q)) * 2.0 + LEAST(t.votes_count, 20)::real * 0.05)::real AS rel
    FROM forum_topics t
    JOIN forum_categories cat ON cat.id = t.category_id
    CROSS JOIN clean c
    WHERE c.q IS NOT NULL
      AND NOT t.hidden
      AND t.has_solution
      AND (t.search_doc @@ plainto_tsquery('simple', c.q) OR t.title ILIKE '%' || c.q || '%')
    ORDER BY rel DESC, t.votes_count DESC,t.id
    LIMIT 3
)
SELECT 'module'::text AS node_kind, id, slug, title, short_summary, price_kopecks, rel FROM seed_modules
UNION ALL
SELECT 'companion_module'::text, id, slug, title, short_summary, price_kopecks, rel FROM neighbor_modules
UNION ALL
SELECT 'fixed_service'::text, id, slug, title, subtitle, price_kopecks, rel FROM fixed_packages
UNION ALL
SELECT 'solved_topic'::text, id, slug, title, subtitle, price_kopecks, rel FROM solved_threads
ORDER BY 7 DESC, 1, 2;
$$;

CREATE OR REPLACE FUNCTION exchange_top_executors_graph(
    target_category text DEFAULT '',
    limit_n int DEFAULT 6
)
RETURNS TABLE(
    user_id uuid,
    username text,
    display_name text,
    completed_deals bigint,
    solved_topics bigint,
    modules_count bigint,
    is_pro bool,
    verified_seller bool,
    score real
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
WITH cfg AS (
    SELECT NULLIF(btrim(target_category), '') AS cat
),
deals_agg AS (
    SELECT d.executor_id AS uid,
           count(*)::bigint AS cnt,
           count(*) FILTER (WHERE cfg.cat IS NOT NULL AND t.category = cfg.cat)::bigint AS cat_cnt
    FROM exchange_deals d
    CROSS JOIN cfg
    LEFT JOIN exchange_tasks t ON t.id = d.task_id
    WHERE d.status = 'completed'
    GROUP BY d.executor_id
),
solved_agg AS (
    SELECT p.author_id AS uid, count(*)::bigint AS cnt
    FROM forum_posts p JOIN forum_topics ft ON ft.id=p.topic_id AND NOT ft.hidden
    WHERE p.is_solution AND NOT p.hidden
    GROUP BY p.author_id
),
mods_agg AS (
    SELECT m.seller_id AS uid, count(*)::bigint AS cnt
    FROM modules m
    WHERE m.status = 'published' AND NOT m.is_demo
    GROUP BY m.seller_id
),
active_pro AS (
    SELECT DISTINCT s.seller_id AS uid
    FROM exchange_pro_subscriptions s
    WHERE s.status = 'active' AND s.expires_at > now()
),
exec_stats AS (
    SELECT u.id AS uid,
           u.username,
           CASE WHEN u.username = 'alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS dname,
           coalesce(da.cnt, 0) AS deals_cnt,
           coalesce(da.cat_cnt, 0) AS cat_deals_cnt,
           coalesce(sa.cnt, 0) AS solved_cnt,
           coalesce(ma.cnt, 0) AS mods_cnt,
           (ap.uid IS NOT NULL) AS has_pro,
           (sp.verified_at IS NOT NULL) AS is_verified
    FROM users u
    LEFT JOIN seller_profiles sp ON sp.user_id = u.id
    LEFT JOIN deals_agg da ON da.uid = u.id
    LEFT JOIN solved_agg sa ON sa.uid = u.id
    LEFT JOIN mods_agg ma ON ma.uid = u.id
    LEFT JOIN active_pro ap ON ap.uid = u.id
    WHERE u.is_seller
      AND u.seller_status = 'approved'
      AND NOT u.is_anonymized
      AND NOT u.is_ai_bot
)
SELECT uid, username, dname, deals_cnt, solved_cnt, mods_cnt, has_pro, is_verified,
       (
           deals_cnt * 4.0
           + cat_deals_cnt * 3.5
           + solved_cnt * 1.5
           + mods_cnt * 2.0
           + CASE WHEN has_pro THEN 3.0 ELSE 0.0 END
           + CASE WHEN is_verified THEN 2.0 ELSE 0.0 END
       )::real AS score
FROM exec_stats
WHERE deals_cnt > 0 OR solved_cnt > 0 OR mods_cnt > 0 OR has_pro
ORDER BY score DESC, cat_deals_cnt DESC, deals_cnt DESC, mods_cnt DESC,uid
LIMIT LEAST(GREATEST(limit_n, 1), 24);
$$;
