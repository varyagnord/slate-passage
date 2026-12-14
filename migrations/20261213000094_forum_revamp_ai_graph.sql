-- =============================================================================
-- Миграция 000094: Перезагрузка форума Мир OpenCart (UX, голосования, цитаты,
-- подписки, граф похожих решённых тем, ИИ-движок холодного старта, индексы PG19)
-- =============================================================================

-- 1. Расширение forum_topics структурированным окружением, метриками и статусами
ALTER TABLE forum_topics
    ADD COLUMN IF NOT EXISTS oc_build TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS php_version TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS theme_name TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS votes_count INT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS has_solution BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS last_post_author_id UUID REFERENCES users(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS ai_first_line_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS snippet TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS tags TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now();

-- 2. Расширение forum_posts цитатами, голосами «Полезно», пометкой ИИ-дежурного и правками
ALTER TABLE forum_posts
    ADD COLUMN IF NOT EXISTS reply_to_post_id UUID REFERENCES forum_posts(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS quoted_excerpt TEXT CHECK (quoted_excerpt IS NULL OR char_length(quoted_excerpt) <= 360),
    ADD COLUMN IF NOT EXISTS votes_count INT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS is_ai_helper BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS edited_at TIMESTAMPTZ;

-- 3. Бэкфилл вычисляемых полей для существующих тем
UPDATE forum_topics t
SET has_solution = EXISTS (
        SELECT 1 FROM forum_posts p
        WHERE p.topic_id = t.id AND p.is_solution AND NOT p.hidden
    ),
    last_post_author_id = COALESCE(
        (SELECT p.author_id FROM forum_posts p
         WHERE p.topic_id = t.id AND NOT p.hidden
         ORDER BY p.created_at DESC, p.id DESC LIMIT 1),
        t.author_id
    ),
    snippet = CASE
        WHEN t.snippet = '' THEN left(trim(regexp_replace(regexp_replace(t.body_html, '<[^>]*>', ' ', 'g'), '\s+', ' ', 'g')), 190)
        ELSE t.snippet
    END
WHERE t.snippet = '' OR t.last_post_author_id IS NULL OR t.has_solution = false;

-- 4. Новые живые разделы сообщества для вовлечения владельцев магазинов и разработчиков
INSERT INTO forum_categories (slug, title, description, sort_order) VALUES
    ('store-audit', 'Разбор магазина и Core Web Vitals', 'Бесплатный аудит скорости, UX чекаута, 54-ФЗ и конверсии магазинов на OpenCart', 8),
    ('task-exchange', 'Биржа задач и доработки', 'Разовые задачи, адаптация модулей под шаблоны и поиск проверенных OpenCart-разработчиков', 9)
ON CONFLICT (slug) DO NOTHING;

-- 5. Голосования «Полезно / Спасибо» (защита от повторного голоса частичными уникальными индексами)
CREATE TABLE IF NOT EXISTS forum_votes (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    topic_id UUID REFERENCES forum_topics(id) ON DELETE CASCADE,
    post_id UUID REFERENCES forum_posts(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT forum_votes_single_target CHECK ((topic_id IS NOT NULL) <> (post_id IS NOT NULL))
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_forum_votes_topic_user
    ON forum_votes (user_id, topic_id) WHERE topic_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_forum_votes_post_user
    ON forum_votes (user_id, post_id) WHERE post_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_forum_votes_post_lookup
    ON forum_votes (post_id) WHERE post_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_forum_votes_topic_lookup
    ON forum_votes (topic_id) WHERE topic_id IS NOT NULL;

-- 6. Подписки на темы и очередь уведомлений (ответы, @упоминания, решение, пинг автора модуля)
CREATE TABLE IF NOT EXISTS forum_topic_subscriptions (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    topic_id UUID NOT NULL REFERENCES forum_topics(id) ON DELETE CASCADE,
    notify_telegram BOOLEAN NOT NULL DEFAULT true,
    notify_email BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, topic_id)
);

CREATE INDEX IF NOT EXISTS idx_forum_subscriptions_topic
    ON forum_topic_subscriptions (topic_id, notify_telegram, notify_email);

CREATE TABLE IF NOT EXISTS forum_notifications (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    topic_id UUID NOT NULL REFERENCES forum_topics(id) ON DELETE CASCADE,
    post_id UUID REFERENCES forum_posts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('reply', 'mention', 'solution', 'module_question', 'ai_helper')),
    title TEXT NOT NULL,
    target_path TEXT NOT NULL,
    read_at TIMESTAMPTZ,
    dispatched_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_forum_notifications_unread
    ON forum_notifications (user_id, created_at DESC) WHERE read_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_forum_notifications_dispatch
    ON forum_notifications (created_at ASC) WHERE dispatched_at IS NULL;

-- 7. Граф похожих и решённых тем (внутренняя SEO-перелинковка и мгновенный блок «Похожие решения»)
CREATE TABLE IF NOT EXISTS forum_topic_relations (
    source_topic_id UUID NOT NULL REFERENCES forum_topics(id) ON DELETE CASCADE,
    related_topic_id UUID NOT NULL REFERENCES forum_topics(id) ON DELETE CASCADE,
    score REAL NOT NULL DEFAULT 0.0,
    reason TEXT NOT NULL DEFAULT 'fts_similarity',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (source_topic_id, related_topic_id),
    CONSTRAINT forum_topic_relations_no_self CHECK (source_topic_id <> related_topic_id)
);

CREATE INDEX IF NOT EXISTS idx_forum_topic_relations_lookup
    ON forum_topic_relations (source_topic_id, score DESC);

-- 8. Единая панель управления ИИ-инструментами и рычагами роста форума (/admin/forum)
CREATE TABLE IF NOT EXISTS forum_ai_config (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    first_line_enabled BOOLEAN NOT NULL DEFAULT true,
    first_line_auto_publish BOOLEAN NOT NULL DEFAULT false,
    first_line_delay_minutes INT NOT NULL DEFAULT 30 CHECK (first_line_delay_minutes BETWEEN 5 AND 1440),
    ai_helper_name TEXT NOT NULL DEFAULT 'ИИ-дежурный Мир OpenCart',
    seed_guides_enabled BOOLEAN NOT NULL DEFAULT true,
    seed_guides_auto_publish BOOLEAN NOT NULL DEFAULT false,
    duplicate_linker_enabled BOOLEAN NOT NULL DEFAULT true,
    telegram_digest_enabled BOOLEAN NOT NULL DEFAULT true,
    spam_triage_enabled BOOLEAN NOT NULL DEFAULT true,
    store_audit_enabled BOOLEAN NOT NULL DEFAULT true,
    task_exchange_enabled BOOLEAN NOT NULL DEFAULT true,
    max_ai_replies_per_day INT NOT NULL DEFAULT 25 CHECK (max_ai_replies_per_day BETWEEN 1 AND 500),
    daily_token_budget INT NOT NULL DEFAULT 150000 CHECK (daily_token_budget BETWEEN 5000 AND 5000000),
    min_confidence SMALLINT NOT NULL DEFAULT 72 CHECK (min_confidence BETWEEN 30 AND 99),
    telegram_digest_channel TEXT NOT NULL DEFAULT '@miropencart',
    extra_settings JSONB NOT NULL DEFAULT '{"nudge_missing_env": true, "auto_ping_indexnow_on_solution": true, "edit_window_minutes": 30}'::jsonb,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by UUID REFERENCES users(id) ON DELETE SET NULL
);

INSERT INTO forum_ai_config (singleton) VALUES (true) ON CONFLICT (singleton) DO NOTHING;

-- 9. Очередь черновиков ИИ (первая линия, справочники-магниты, Telegram-дайджест)
CREATE TABLE IF NOT EXISTS forum_ai_drafts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    kind TEXT NOT NULL CHECK (kind IN ('first_line_reply', 'seo_seed_guide', 'telegram_digest', 'env_nudge')),
    topic_id UUID REFERENCES forum_topics(id) ON DELETE CASCADE,
    category_slug TEXT NOT NULL DEFAULT 'troubleshooting',
    module_id UUID REFERENCES modules(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    body_markdown TEXT NOT NULL,
    body_html TEXT NOT NULL,
    confidence SMALLINT NOT NULL DEFAULT 80,
    sources JSONB NOT NULL DEFAULT '[]'::jsonb,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected', 'published')),
    reviewer_id UUID REFERENCES users(id) ON DELETE SET NULL,
    review_note TEXT NOT NULL DEFAULT '',
    published_topic_id UUID REFERENCES forum_topics(id) ON DELETE SET NULL,
    published_post_id UUID REFERENCES forum_posts(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_forum_ai_drafts_queue
    ON forum_ai_drafts (status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_forum_ai_drafts_topic
    ON forum_ai_drafts (topic_id, kind) WHERE topic_id IS NOT NULL;

-- 10. Журнал запусков ИИ-циклов и суточного лимита токенов
CREATE TABLE IF NOT EXISTS forum_ai_runs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    engine TEXT NOT NULL,
    trigger_source TEXT NOT NULL DEFAULT 'worker',
    status TEXT NOT NULL DEFAULT 'ok',
    items_processed INT NOT NULL DEFAULT 0,
    drafts_created INT NOT NULL DEFAULT 0,
    published_count INT NOT NULL DEFAULT 0,
    tokens_used INT NOT NULL DEFAULT 0,
    summary TEXT NOT NULL DEFAULT '',
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_forum_ai_runs_daily
    ON forum_ai_runs (started_at DESC, engine);

-- 11. Высокопроизводительные частичные и составные индексы PostgreSQL 19 для ленты, фильтров и лидерборда
CREATE INDEX IF NOT EXISTS idx_forum_topics_active
    ON forum_topics (is_pinned DESC, last_post_at DESC, id DESC) WHERE NOT hidden;
CREATE INDEX IF NOT EXISTS idx_forum_topics_unanswered
    ON forum_topics (is_pinned DESC, created_at DESC, id DESC) WHERE NOT hidden AND replies_count = 0;
CREATE INDEX IF NOT EXISTS idx_forum_topics_solved
    ON forum_topics (is_pinned DESC, last_post_at DESC, id DESC) WHERE NOT hidden AND has_solution;
CREATE INDEX IF NOT EXISTS idx_forum_topics_popular
    ON forum_topics (votes_count DESC, views_count DESC, last_post_at DESC, id DESC) WHERE NOT hidden;
CREATE INDEX IF NOT EXISTS idx_forum_topics_build
    ON forum_topics (oc_build, last_post_at DESC) WHERE NOT hidden AND oc_build <> '';
CREATE INDEX IF NOT EXISTS idx_forum_topics_module
    ON forum_topics (module_id, has_solution DESC, last_post_at DESC) WHERE NOT hidden AND module_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_forum_topics_ai_pending
    ON forum_topics (created_at ASC)
    WHERE NOT hidden AND NOT locked AND replies_count = 0 AND ai_first_line_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_forum_topics_tags_gin
    ON forum_topics USING gin (tags) WHERE NOT hidden;
CREATE INDEX IF NOT EXISTS idx_forum_posts_leaderboard
    ON forum_posts (author_id, created_at DESC) WHERE NOT hidden AND NOT is_ai_helper;
CREATE INDEX IF NOT EXISTS idx_forum_posts_reply_parent
    ON forum_posts (reply_to_post_id) WHERE reply_to_post_id IS NOT NULL;
