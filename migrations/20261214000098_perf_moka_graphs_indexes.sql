-- =============================================================================
-- Миграция 000098: Максимальная оптимизация PostgreSQL 19 (индексы INCLUDE,
-- частичные индексы под 4 ГБ RAM, pg_trgm и цикл-безопасные графовые функции)
-- =============================================================================

-- 1. Индексы «Биржи Мир OpenCart» (Index-Only Scans и устранение коррелированных подзапросов)
CREATE INDEX IF NOT EXISTS idx_exchange_tasks_open_feed
    ON exchange_tasks (is_urgent DESC, created_at DESC, id DESC)
    INCLUDE (slug, buyer_id, title, category, oc_version, budget_min_kopecks, budget_max_kopecks, deadline_days, is_friendly_repeat, bids_count, visible_to_all_at)
    WHERE status = 'open' AND is_private_nda = false;

CREATE INDEX IF NOT EXISTS idx_exchange_tasks_public_slug
    ON exchange_tasks (slug)
    INCLUDE (id, buyer_id, title, category, oc_version, budget_min_kopecks, budget_max_kopecks, deadline_days, settlement_mode, is_urgent, is_private_nda, bids_count, status);

CREATE INDEX IF NOT EXISTS idx_exchange_pro_active_cover
    ON exchange_pro_subscriptions (seller_id)
    INCLUDE (expires_at)
    WHERE status = 'active';

CREATE INDEX IF NOT EXISTS idx_exchange_bids_task_cover
    ON exchange_bids (task_id, is_boosted DESC, created_at ASC)
    INCLUDE (executor_id, price_kopecks, days, contact_leak_flagged, status);

CREATE INDEX IF NOT EXISTS idx_exchange_milestones_deal_cover
    ON exchange_milestones (deal_id, position ASC)
    INCLUDE (title, amount_kopecks, status, ocmod_scan_status, act_pep_signed, auto_accept_at);

CREATE INDEX IF NOT EXISTS idx_exchange_deals_completed_executor
    ON exchange_deals (executor_id, updated_at DESC)
    WHERE status = 'completed';

CREATE INDEX IF NOT EXISTS idx_exchange_fixed_services_module
    ON exchange_fixed_services (module_id, orders_count DESC, created_at DESC)
    INCLUDE (slug, author_id, title, price_kopecks, turnaround_days, oc_versions)
    WHERE active = true AND module_id IS NOT NULL;

-- 2. Покрывающие и триграммные индексы каталога, документации, заказов и форума
CREATE INDEX IF NOT EXISTS idx_modules_pub_ranking_cover
    ON modules (sales_count DESC, rating_avg DESC, id)
    INCLUDE (slug, title, short_summary, price_kopecks, is_free, current_version, seller_id, category_id)
    WHERE status = 'published' AND NOT is_demo;

CREATE INDEX IF NOT EXISTS idx_modules_trgm_summary
    ON modules USING gin (short_summary gin_trgm_ops)
    WHERE status = 'published' AND NOT is_demo;

CREATE INDEX IF NOT EXISTS idx_module_docs_pages_trgm_title
    ON module_docs_pages USING gin (title gin_trgm_ops)
    WHERE is_published;

CREATE INDEX IF NOT EXISTS idx_forum_topics_trgm_title
    ON forum_topics USING gin (title gin_trgm_ops)
    WHERE NOT hidden;

CREATE INDEX IF NOT EXISTS idx_forum_topic_relations_reverse
    ON forum_topic_relations (related_topic_id, score DESC)
    INCLUDE (source_topic_id, reason);

CREATE INDEX IF NOT EXISTS idx_forum_posts_topic_solution_cover
    ON forum_posts (topic_id, votes_count DESC, created_at ASC, id ASC)
    INCLUDE (author_id, is_solution, is_ai_helper, reply_to_post_id)
    WHERE NOT hidden;

-- Ускорение проверки verified buyer в форуме и карточках (Semi-Join)
CREATE INDEX IF NOT EXISTS idx_orders_buyer_paid
    ON orders (buyer_id, id)
    WHERE status = 'paid';

CREATE INDEX IF NOT EXISTS idx_order_items_module_order
    ON order_items (module_id, order_id)
    INCLUDE (seller_id, qty);

-- Ускорение входящих и последних сообщений ЛС (покрывающий B-Tree без чтения кучи)
CREATE INDEX IF NOT EXISTS idx_direct_messages_conv_latest
    ON direct_messages (conversation_id, created_at DESC, id DESC)
    INCLUDE (sender_id, source_lang, origin_channel, is_read);

CREATE INDEX IF NOT EXISTS idx_conversations_seller_updated
    ON conversations (seller_id, updated_at DESC, id DESC)
    INCLUDE (buyer_id, module_id, has_purchased);

CREATE INDEX IF NOT EXISTS idx_conversations_buyer_updated
    ON conversations (buyer_id, updated_at DESC, id DESC)
    INCLUDE (seller_id, module_id, has_purchased);

-- 3. Цикл-безопасный граф зависимостей модулей (замена на path-guard + отключение JIT)
CREATE OR REPLACE FUNCTION catalog_relations(source uuid, locale text)
RETURNS TABLE(slug text, title text, kind text, note text)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
WITH RECURSIVE deps(id, depth, path) AS (
    SELECT source, 0, ARRAY[source]
    UNION ALL
    SELECT r.to_module_id, d.depth + 1, d.path || r.to_module_id
    FROM deps d
    JOIN module_relations r ON r.from_module_id = d.id AND r.relation_type = 'requires'
    JOIN modules dest ON dest.id = r.to_module_id AND dest.status = 'published' AND NOT dest.is_demo
    WHERE d.depth < 3
      AND NOT (r.to_module_id = ANY(d.path))
),
links AS (
    SELECT to_module_id AS id, relation_type, note
    FROM module_relations
    WHERE from_module_id = source
    UNION
    SELECT from_module_id AS id, relation_type, note
    FROM module_relations
    WHERE to_module_id = source AND relation_type IN ('conflicts_with', 'recommended_with')
    UNION ALL
    SELECT id, 'indirect'::text, ''::text
    FROM (SELECT DISTINCT id FROM deps WHERE depth > 1) indirect_ids
    WHERE NOT EXISTS (
        SELECT 1 FROM module_relations r
        WHERE r.from_module_id = source AND r.to_module_id = indirect_ids.id AND r.relation_type = 'requires'
    )
)
SELECT DISTINCT m.slug, coalesce(t.title, m.title), l.relation_type, l.note
FROM links l
JOIN modules m ON m.id = l.id
LEFT JOIN module_translations t ON t.module_id = m.id AND t.lang = locale
WHERE m.id <> source
  AND m.status = 'published'
  AND NOT m.is_demo
ORDER BY 3, 2, 1
LIMIT 30;
$$;

-- 4. Граф похожих и решённых тем форума глубиной до 2 переходов (прямые + обратные + транзитивные рёбра)
CREATE OR REPLACE FUNCTION forum_related_topics_2hop(source_id uuid, limit_n int DEFAULT 4)
RETURNS TABLE(
    category_slug text,
    topic_slug text,
    title text,
    has_solution boolean,
    replies_count int,
    votes_count int,
    oc_build text
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
WITH hop1 AS (
    SELECT r.related_topic_id AS tid, r.score::real AS w
    FROM forum_topic_relations r
    WHERE r.source_topic_id = source_id
    UNION ALL
    SELECT r.source_topic_id AS tid, (r.score * 0.90)::real AS w
    FROM forum_topic_relations r
    WHERE r.related_topic_id = source_id
),
hop2 AS (
    SELECT r2.related_topic_id AS tid, (h1.w * LEAST(1.0, r2.score) * 0.55)::real AS w
    FROM hop1 h1
    JOIN forum_topic_relations r2 ON r2.source_topic_id = h1.tid
    WHERE r2.related_topic_id <> source_id
),
same_module AS (
    SELECT t2.id AS tid, 0.35::real AS w
    FROM forum_topics src
    JOIN forum_topics t2 ON t2.module_id = src.module_id
    WHERE src.id = source_id
      AND src.module_id IS NOT NULL
      AND t2.id <> source_id
      AND NOT t2.hidden
),
ranked AS (
    SELECT tid, MAX(w) AS graph_score
    FROM (
        SELECT * FROM hop1
        UNION ALL
        SELECT * FROM hop2
        UNION ALL
        SELECT * FROM same_module
    ) edges
    WHERE tid <> source_id
    GROUP BY tid
)
SELECT c.slug, t.slug, t.title, t.has_solution, t.replies_count, t.votes_count, t.oc_build
FROM ranked rk
JOIN forum_topics t ON t.id = rk.tid AND NOT t.hidden
JOIN forum_categories c ON c.id = t.category_id
ORDER BY t.has_solution DESC, rk.graph_score DESC, t.votes_count DESC, t.last_post_at DESC
LIMIT LEAST(GREATEST(limit_n, 1), 12);
$$;

-- 5. Синергетический граф Биржи: готовые модули + их связки в графе + пакеты установки + решённые темы форума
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
WITH clean AS (
    SELECT NULLIF(trim(query_text), '') AS q,
           NULLIF(trim(target_oc), '') AS oc,
           NULLIF(trim(target_category), '') AS cat
),
seed_modules AS (
    SELECT m.id, m.slug, m.title, m.short_summary, m.price_kopecks,
           (
               ts_rank_cd(to_tsvector('russian', m.title || ' ' || m.short_summary), websearch_to_tsquery('russian', c.q)) * 3.0
               + similarity(lower(m.title), lower(c.q)) * 2.0
               + CASE WHEN c.oc IS NOT NULL AND exists(SELECT 1 FROM unnest(m.compatible_builds) b WHERE c.oc ILIKE '%' || b || '%') THEN 0.5 ELSE 0.0 END
               + LEAST(m.sales_count, 50)::real * 0.01
           )::real AS rel
    FROM modules m, clean c
    WHERE c.q IS NOT NULL
      AND m.status = 'published'
      AND NOT m.is_demo
      AND (
          to_tsvector('russian', m.title || ' ' || m.short_summary) @@ websearch_to_tsquery('russian', c.q)
          OR m.title % c.q
          OR m.title ILIKE '%' || c.q || '%'
          OR m.short_summary ILIKE '%' || c.q || '%'
      )
    ORDER BY rel DESC, m.sales_count DESC
    LIMIT 4
),
neighbor_modules AS (
    SELECT DISTINCT ON (m2.id)
           m2.id, m2.slug, m2.title,
           coalesce(NULLIF(r.note, ''), m2.short_summary) AS short_summary,
           m2.price_kopecks,
           (sm.rel * 0.65)::real AS rel
    FROM seed_modules sm
    JOIN module_relations r ON r.from_module_id = sm.id AND r.relation_type IN ('recommended_with', 'requires')
    JOIN modules m2 ON m2.id = r.to_module_id AND m2.status = 'published' AND NOT m2.is_demo
    WHERE NOT EXISTS (SELECT 1 FROM seed_modules x WHERE x.id = m2.id)
    ORDER BY m2.id, sm.rel DESC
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
    WHERE s.active = true
      AND (
          sm.id IS NOT NULL
          OR (c.q IS NOT NULL AND (s.title ILIKE '%' || c.q || '%' OR s.description ILIKE '%' || c.q || '%'))
      )
    ORDER BY rel DESC, s.orders_count DESC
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
    ORDER BY rel DESC, t.votes_count DESC
    LIMIT 3
)
SELECT 'module'::text AS node_kind, id, slug, title, short_summary, price_kopecks, rel FROM seed_modules
UNION ALL
SELECT 'companion_module'::text, id, slug, title, short_summary, price_kopecks, rel FROM neighbor_modules
UNION ALL
SELECT 'fixed_service'::text, id, slug, title, subtitle, price_kopecks, rel FROM fixed_packages
UNION ALL
SELECT 'solved_topic'::text, id, slug, title, subtitle, price_kopecks, rel FROM solved_threads
ORDER BY 7 DESC, 1;
$$;

-- 6. Граф репутации исполнителей Биржи (PRO + закрытые сделки + решения на форуме + модули)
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
WITH exec_stats AS (
    SELECT u.id AS uid,
           u.username,
           CASE WHEN u.username = 'alfa_it' THEN 'OpenCarter' ELSE u.display_name END AS dname,
           (SELECT COUNT(*) FROM exchange_deals d WHERE d.executor_id = u.id AND d.status = 'completed') AS deals_cnt,
           (SELECT COUNT(*) FROM forum_posts p WHERE p.author_id = u.id AND p.is_solution AND NOT p.hidden) AS solved_cnt,
           (SELECT COUNT(*) FROM modules m WHERE m.seller_id = u.id AND m.status = 'published' AND NOT m.is_demo) AS mods_cnt,
           EXISTS (SELECT 1 FROM exchange_pro_subscriptions s WHERE s.seller_id = u.id AND s.status = 'active' AND s.expires_at > now()) AS has_pro,
           (sp.verified_at IS NOT NULL) AS is_verified
    FROM users u
    LEFT JOIN seller_profiles sp ON sp.user_id = u.id
    WHERE u.is_seller
      AND u.seller_status = 'approved'
      AND NOT u.is_anonymized
      AND NOT u.is_ai_bot
)
SELECT uid, username, dname, deals_cnt, solved_cnt, mods_cnt, has_pro, is_verified,
       (
           deals_cnt * 4.0
           + solved_cnt * 1.5
           + mods_cnt * 2.0
           + CASE WHEN has_pro THEN 3.0 ELSE 0.0 END
           + CASE WHEN is_verified THEN 2.0 ELSE 0.0 END
       )::real AS score
FROM exec_stats
WHERE deals_cnt > 0 OR solved_cnt > 0 OR mods_cnt > 0 OR has_pro
ORDER BY score DESC, deals_cnt DESC, mods_cnt DESC
LIMIT LEAST(GREATEST(limit_n, 1), 24);
$$;
