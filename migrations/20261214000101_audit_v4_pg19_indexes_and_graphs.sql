-- =============================================================================
-- Миграция 000101 (Аудит v4): Покрывающие и частичные индексы PostgreSQL 19,
-- оптимизация user_unread_counters (Index-Only UNION) и графа исполнителей Биржи
-- =============================================================================

-- 1. История заказов покупателя в /account (индексный доступ по buyer_id + created_at DESC)
CREATE INDEX IF NOT EXISTS idx_orders_buyer_history_cover
    ON orders (buyer_id, created_at DESC, id DESC)
    INCLUDE (status, provider, total_kopecks);

-- 2. Частичный индекс решённых постов форума по автору (ускорение графа исполнителей и профилей)
CREATE INDEX IF NOT EXISTS idx_forum_posts_author_solutions
    ON forum_posts (author_id)
    WHERE is_solution AND NOT hidden;

-- 3. Покрывающий частичный индекс опубликованных модулей автора (для /authors/{slug}, /authors и графа Биржи)
CREATE INDEX IF NOT EXISTS idx_modules_seller_published_cover
    ON modules (seller_id, sales_count DESC, rating_avg DESC, id)
    INCLUDE (slug, title, short_summary, price_kopecks, is_free, category_id, reviews_count)
    WHERE status = 'published' AND NOT is_demo;

-- 4. Покрывающие индексы ленты новостей, блога и связанных модулей блога
CREATE INDEX IF NOT EXISTS idx_site_news_published_feed_cover
    ON site_news (published_at DESC, id DESC)
    INCLUDE (slug, title, excerpt, updated_at, publish_tg, publish_max, publish_dzen_rss, dzen_category)
    WHERE published_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_blog_posts_published_feed_cover
    ON blog_posts (published_at DESC, slug)
    INCLUDE (id, source_lang, author_id, updated_at)
    WHERE is_published;

CREATE INDEX IF NOT EXISTS idx_blog_post_modules_post_order
    ON blog_post_modules (post_id, sort_order ASC, module_id);

-- 5. Частичный покрывающий индекс живого чата главной (ускорение keyset-пагинации и EXISTS)
CREATE INDEX IF NOT EXISTS idx_homepage_chat_active_feed
    ON homepage_chat_messages (created_at DESC, id DESC)
    INCLUDE (user_id, source_lang, attachment)
    WHERE NOT is_deleted AND archive_id IS NULL;

-- 6. Индексы правил ценообразования модуля в редакторе продавца и квотировании
CREATE INDEX IF NOT EXISTS idx_module_volume_discounts_mod_qty
    ON module_volume_discounts (module_id, min_qty ASC);

CREATE INDEX IF NOT EXISTS idx_module_timed_discounts_mod_enabled
    ON module_timed_discounts (module_id, enabled DESC);

CREATE INDEX IF NOT EXISTS idx_module_promo_codes_mod_enabled
    ON module_promo_codes (module_id, enabled DESC, code ASC);

-- 7. Оптимизация user_unread_counters(uid): замена OR на UNION для 100% Index-Only Scans
CREATE OR REPLACE FUNCTION user_unread_counters(uid uuid)
RETURNS TABLE(
    dm_unread       bigint,
    forum_unread    bigint,
    exchange_active bigint
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
WITH my_convs AS (
    SELECT c.id FROM conversations c WHERE c.buyer_id = uid
    UNION
    SELECT c.id FROM conversations c WHERE c.seller_id = uid
),
my_active_deals AS (
    SELECT d.id FROM exchange_deals d
    WHERE d.buyer_id = uid
      AND d.status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'disputed')
    UNION
    SELECT d.id FROM exchange_deals d
    WHERE d.executor_id = uid
      AND d.status IN ('awaiting_funding', 'escrow_funded', 'in_progress', 'disputed')
)
SELECT
    (
        SELECT count(*)::bigint
        FROM my_convs mc
        JOIN direct_messages dm ON dm.conversation_id = mc.id
        WHERE dm.sender_id <> uid
          AND NOT dm.is_read
    ) AS dm_unread,
    (
        SELECT count(*)::bigint
        FROM forum_notifications fn
        WHERE fn.user_id = uid
          AND fn.read_at IS NULL
    ) AS forum_unread,
    (
        SELECT count(*)::bigint
        FROM my_active_deals
    ) AS exchange_active;
$$;

-- 8. Оптимизация графа репутации исполнителей Биржи: замена 4 коррелированных подзапросов на CTE-агрегацию по частичным индексам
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
WITH deals_agg AS (
    SELECT d.executor_id AS uid, count(*)::bigint AS cnt
    FROM exchange_deals d
    WHERE d.status = 'completed'
    GROUP BY d.executor_id
),
solved_agg AS (
    SELECT p.author_id AS uid, count(*)::bigint AS cnt
    FROM forum_posts p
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
