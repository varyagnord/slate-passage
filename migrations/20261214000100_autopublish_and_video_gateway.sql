-- =============================================================================
-- Миграция 000100: Автопубликатор новостей/событий (TG, MAX, Дзен RSS 2.0)
-- и безопасный гибридный видеошлюз (VK Видео / Rutube: OAuth автора + пулы)
-- Оптимизировано для PostgreSQL 19: uuidv7(), покрывающие INCLUDE-индексы,
-- частичные индексы для очередей FOR UPDATE SKIP LOCKED, графы маршрутизации.
-- =============================================================================

-- 1. Расширение site_news для каналов автопубликации и Дзен RSS 2.0
ALTER TABLE site_news
    ADD COLUMN IF NOT EXISTS publish_tg       BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS publish_max      BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS publish_dzen_rss BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS cover_url        TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS dzen_category    TEXT NOT NULL DEFAULT 'Технологии',
    ADD COLUMN IF NOT EXISTS tags             TEXT[] NOT NULL DEFAULT '{}';

CREATE INDEX IF NOT EXISTS idx_site_news_dzen_rss_cover
    ON site_news (published_at DESC, id DESC)
    INCLUDE (slug, title, excerpt, cover_url, dzen_category, tags, updated_at)
    WHERE published_at IS NOT NULL AND publish_dzen_rss;

CREATE INDEX IF NOT EXISTS idx_site_news_tags_gin
    ON site_news USING gin (tags)
    WHERE array_length(tags, 1) > 0;

-- 2. Настройки автопубликатора (singleton)
CREATE TABLE IF NOT EXISTS autopublish_settings (
    singleton             BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    enabled               BOOLEAN NOT NULL DEFAULT false,
    quiet_hours_enabled   BOOLEAN NOT NULL DEFAULT true,
    quiet_start_hour      SMALLINT NOT NULL DEFAULT 23 CHECK (quiet_start_hour BETWEEN 0 AND 23),
    quiet_end_hour        SMALLINT NOT NULL DEFAULT 8 CHECK (quiet_end_hour BETWEEN 0 AND 23),
    min_interval_minutes  INT NOT NULL DEFAULT 10 CHECK (min_interval_minutes BETWEEN 0 AND 1440),
    default_utm_campaign  TEXT NOT NULL DEFAULT 'autopublish',
    dzen_feed_enabled     BOOLEAN NOT NULL DEFAULT true,
    dzen_feed_title       TEXT NOT NULL DEFAULT 'Мир OpenCart — новости и релизы',
    dzen_feed_description TEXT NOT NULL DEFAULT 'Официальные новости маркетплейса модулей OpenCart, обновления интеграций и анонсы.',
    dzen_token_hash       BYTEA,
    dzen_last_fetched_at  TIMESTAMPTZ,
    dzen_last_user_agent  TEXT NOT NULL DEFAULT '',
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO autopublish_settings (singleton) VALUES (true) ON CONFLICT DO NOTHING;

-- 3. Каналы автопубликации (Telegram-каналы, MAX-каналы/чаты, Дзен RSS)
CREATE TABLE IF NOT EXISTS autopublish_channels (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    provider            TEXT NOT NULL CHECK (provider IN ('telegram', 'max', 'dzen_rss')),
    label               TEXT NOT NULL CHECK (char_length(label) BETWEEN 1 AND 80),
    target_ref          TEXT NOT NULL CHECK (char_length(target_ref) BETWEEN 1 AND 160),
    token_ciphertext    BYTEA,
    template_body       TEXT NOT NULL DEFAULT E'📢 <b>{{title}}</b>\n\n{{excerpt}}\n\n{{tags}}',
    utm_source          TEXT NOT NULL DEFAULT '',
    attach_cover        BOOLEAN NOT NULL DEFAULT true,
    include_link_button BOOLEAN NOT NULL DEFAULT true,
    button_label        TEXT NOT NULL DEFAULT 'Читать подробнее',
    enabled             BOOLEAN NOT NULL DEFAULT true,
    generation          UUID NOT NULL DEFAULT uuidv7(),
    last_published_at   TIMESTAMPTZ,
    last_error          TEXT,
    sent_count          BIGINT NOT NULL DEFAULT 0,
    fail_count          BIGINT NOT NULL DEFAULT 0,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider, target_ref)
);

CREATE INDEX IF NOT EXISTS idx_autopublish_channels_active
    ON autopublish_channels (provider, id)
    INCLUDE (label, target_ref, utm_source, attach_cover, include_link_button, button_label)
    WHERE enabled;

-- 4. Граф маршрутизации автопубликаций: (source_kind, category_slug) -> channel_id
CREATE TABLE IF NOT EXISTS autopublish_route_graph (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    source_kind   TEXT NOT NULL CHECK (source_kind IN ('news', 'module_release', 'forum_digest', 'exchange_top')),
    category_slug TEXT NOT NULL DEFAULT '',
    channel_id    UUID NOT NULL REFERENCES autopublish_channels(id) ON DELETE CASCADE,
    priority      INT NOT NULL DEFAULT 10,
    auto_publish  BOOLEAN NOT NULL DEFAULT true,
    delay_minutes INT NOT NULL DEFAULT 0 CHECK (delay_minutes BETWEEN 0 AND 1440),
    enabled       BOOLEAN NOT NULL DEFAULT true,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (source_kind, category_slug, channel_id)
);

CREATE INDEX IF NOT EXISTS idx_autopublish_route_graph_lookup
    ON autopublish_route_graph (source_kind, category_slug, priority ASC, id ASC)
    INCLUDE (channel_id, auto_publish, delay_minutes)
    WHERE enabled;

-- 5. Очередь (outbox) автопубликаций с идемпотентностью и покрывающими индексами
CREATE TABLE IF NOT EXISTS autopublish_outbox (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    dedupe_key          TEXT NOT NULL UNIQUE,
    channel_id          UUID NOT NULL REFERENCES autopublish_channels(id) ON DELETE CASCADE,
    source_kind         TEXT NOT NULL CHECK (source_kind IN ('news', 'module_release', 'forum_digest', 'exchange_top', 'test')),
    source_id           UUID NOT NULL,
    payload_json        JSONB NOT NULL DEFAULT '{}'::jsonb,
    rendered_text       TEXT NOT NULL DEFAULT '',
    status              TEXT NOT NULL DEFAULT 'queued'
                            CHECK (status IN ('queued', 'sending', 'published', 'failed', 'skipped', 'cancelled')),
    external_message_id TEXT NOT NULL DEFAULT '',
    external_url        TEXT NOT NULL DEFAULT '',
    attempts            INT NOT NULL DEFAULT 0,
    next_run_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    published_at        TIMESTAMPTZ,
    last_error          TEXT NOT NULL DEFAULT '',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_autopublish_outbox_ready
    ON autopublish_outbox (next_run_at ASC, id ASC)
    INCLUDE (channel_id, attempts)
    WHERE status IN ('queued', 'sending');

CREATE INDEX IF NOT EXISTS idx_autopublish_outbox_recent
    ON autopublish_outbox (created_at DESC, id DESC)
    INCLUDE (channel_id, source_kind, status, external_url, external_message_id);

CREATE INDEX IF NOT EXISTS idx_autopublish_outbox_source_cover
    ON autopublish_outbox (source_kind, source_id, channel_id)
    INCLUDE (status, external_url, external_message_id);

CREATE INDEX IF NOT EXISTS idx_autopublish_outbox_stuck
    ON autopublish_outbox (updated_at ASC, id ASC)
    INCLUDE (channel_id, attempts)
    WHERE status = 'sending';

-- 6. Настройки безопасного гибридного видеошлюза (singleton)
CREATE TABLE IF NOT EXISTS video_gateway_settings (
    singleton                BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    enabled                  BOOLEAN NOT NULL DEFAULT false,
    require_verified_author  BOOLEAN NOT NULL DEFAULT true,
    require_premoderation    BOOLEAN NOT NULL DEFAULT true,
    prefer_author_oauth      BOOLEAN NOT NULL DEFAULT true,
    default_provider         TEXT NOT NULL DEFAULT 'vk_video' CHECK (default_provider IN ('vk_video', 'rutube')),
    max_file_mb              INT NOT NULL DEFAULT 250 CHECK (max_file_mb BETWEEN 10 AND 1024),
    max_duration_secs        INT NOT NULL DEFAULT 600 CHECK (max_duration_secs BETWEEN 15 AND 3600),
    daily_quota_per_user     INT NOT NULL DEFAULT 5 CHECK (daily_quota_per_user BETWEEN 1 AND 50),
    quarantine_default_title TEXT NOT NULL DEFAULT 'Карантин (на премодерации)',
    updated_at               TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO video_gateway_settings (singleton) VALUES (true) ON CONFLICT DO NOTHING;

-- 7. Пулы видеохостингов (мульти-сообщества VK Видео / партнёрские слоты Rutube)
CREATE TABLE IF NOT EXISTS video_hosting_pools (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    provider            TEXT NOT NULL CHECK (provider IN ('vk_video', 'rutube')),
    label               TEXT NOT NULL CHECK (char_length(label) BETWEEN 1 AND 80),
    owner_id            BIGINT NOT NULL DEFAULT 0,
    token_ciphertext    BYTEA,
    max_videos          INT NOT NULL DEFAULT 9500 CHECK (max_videos BETWEEN 1 AND 10000),
    current_videos      INT NOT NULL DEFAULT 0 CHECK (current_videos >= 0 AND current_videos <= max_videos),
    quarantine_album_id TEXT NOT NULL DEFAULT '',
    enabled             BOOLEAN NOT NULL DEFAULT true,
    priority            INT NOT NULL DEFAULT 10,
    generation          UUID NOT NULL DEFAULT uuidv7(),
    last_error          TEXT NOT NULL DEFAULT '',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_video_pools_available
    ON video_hosting_pools (provider, priority ASC, current_videos ASC, id ASC)
    INCLUDE (owner_id, max_videos, quarantine_album_id, label)
    WHERE enabled AND token_ciphertext IS NOT NULL AND current_videos < max_videos;

-- 8. Взвешенный граф маршрутизации в плейлисты: (category_slug, purpose) -> (pool_id, playlist)
CREATE TABLE IF NOT EXISTS video_playlist_graph (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    category_slug        TEXT NOT NULL DEFAULT '',
    purpose              TEXT NOT NULL DEFAULT 'module_review'
                             CHECK (purpose IN ('module_review', 'module_guide', 'exchange_demo', 'news')),
    pool_id              UUID NOT NULL REFERENCES video_hosting_pools(id) ON DELETE CASCADE,
    playlist_external_id TEXT NOT NULL DEFAULT '',
    playlist_title       TEXT NOT NULL CHECK (char_length(playlist_title) BETWEEN 1 AND 120),
    weight               INT NOT NULL DEFAULT 100 CHECK (weight BETWEEN 1 AND 10000),
    enabled              BOOLEAN NOT NULL DEFAULT true,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (category_slug, purpose, pool_id, playlist_external_id)
);

CREATE INDEX IF NOT EXISTS idx_video_playlist_graph_route
    ON video_playlist_graph (purpose, category_slug, weight DESC, id ASC)
    INCLUDE (pool_id, playlist_external_id, playlist_title)
    WHERE enabled;

-- 9. Персональные OAuth-подключения авторов (приоритетный безопасный режим без нагрузки на лимит площадки)
CREATE TABLE IF NOT EXISTS video_author_connections (
    user_id                  UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider                 TEXT NOT NULL CHECK (provider IN ('vk_video', 'rutube')),
    external_owner_id        TEXT NOT NULL DEFAULT '',
    display_name             TEXT NOT NULL DEFAULT '',
    playlist_id              TEXT NOT NULL DEFAULT '',
    access_token_ciphertext  BYTEA NOT NULL,
    refresh_token_ciphertext BYTEA,
    expires_at               TIMESTAMPTZ,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, provider)
);

-- 10. Очередь и журнал задач загрузки/транскодинга/премодерации видеошлюза
CREATE TABLE IF NOT EXISTS video_upload_jobs (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    uploader_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id         UUID REFERENCES modules(id) ON DELETE SET NULL,
    ownership_mode    TEXT NOT NULL CHECK (ownership_mode IN ('platform_pool', 'author_oauth')),
    provider          TEXT NOT NULL CHECK (provider IN ('vk_video', 'rutube')),
    pool_id           UUID REFERENCES video_hosting_pools(id) ON DELETE SET NULL,
    playlist_id       TEXT NOT NULL DEFAULT '',
    title             TEXT NOT NULL CHECK (char_length(title) BETWEEN 1 AND 160),
    description       TEXT NOT NULL DEFAULT '' CHECK (char_length(description) <= 2000),
    purpose           TEXT NOT NULL DEFAULT 'module_review'
                          CHECK (purpose IN ('module_review', 'module_guide', 'exchange_demo', 'news')),
    status            TEXT NOT NULL DEFAULT 'queued'
                          CHECK (status IN ('queued', 'uploading', 'processing', 'awaiting_moderation', 'approved', 'rejected', 'failed')),
    progress_pct      SMALLINT NOT NULL DEFAULT 0 CHECK (progress_pct BETWEEN 0 AND 100),
    moderation_note   TEXT NOT NULL DEFAULT '',
    moderated_by      UUID REFERENCES users(id) ON DELETE SET NULL,
    moderated_at      TIMESTAMPTZ,
    external_owner_id TEXT NOT NULL DEFAULT '',
    external_video_id TEXT NOT NULL DEFAULT '',
    embed_url         TEXT NOT NULL DEFAULT '',
    public_url        TEXT NOT NULL DEFAULT '',
    poster_url        TEXT NOT NULL DEFAULT '',
    original_filename TEXT NOT NULL DEFAULT '',
    file_size_bytes   BIGINT NOT NULL DEFAULT 0 CHECK (file_size_bytes >= 0),
    sha256_hex        TEXT NOT NULL DEFAULT '',
    temp_file_path    TEXT NOT NULL DEFAULT '',
    attempts          INT NOT NULL DEFAULT 0,
    next_run_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error        TEXT NOT NULL DEFAULT '',
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_worker
    ON video_upload_jobs (next_run_at ASC, id ASC)
    INCLUDE (provider, ownership_mode, pool_id, attempts)
    WHERE status IN ('queued', 'uploading', 'processing');

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_moderation
    ON video_upload_jobs (created_at DESC, id DESC)
    INCLUDE (uploader_id, module_id, provider, title, public_url, embed_url)
    WHERE status = 'awaiting_moderation';

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_uploader
    ON video_upload_jobs (uploader_id, created_at DESC, id DESC)
    INCLUDE (status, provider, title, public_url, embed_url, progress_pct, ownership_mode);

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_sha
    ON video_upload_jobs (uploader_id, sha256_hex, created_at DESC)
    INCLUDE (status, public_url, embed_url, title)
    WHERE sha256_hex <> '';

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_daily_quota
    ON video_upload_jobs (uploader_id, created_at DESC)
    WHERE status <> 'failed';

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_stuck
    ON video_upload_jobs (updated_at ASC, id ASC)
    INCLUDE (pool_id, temp_file_path, attempts)
    WHERE status = 'uploading';

CREATE INDEX IF NOT EXISTS idx_video_upload_jobs_recent
    ON video_upload_jobs (created_at DESC, id DESC);

-- 11. Быстрые SQL-функции PG19 (SET jit = off) для обхода графов маршрутизации
CREATE OR REPLACE FUNCTION resolve_video_route(
    p_category_slug text,
    p_purpose       text,
    p_provider      text
)
RETURNS TABLE(
    pool_id              uuid,
    provider             text,
    owner_id             bigint,
    playlist_external_id text,
    playlist_title       text,
    quarantine_album_id  text
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
    WITH candidate_edges AS (
        SELECT
            g.pool_id,
            p.provider,
            p.owner_id,
            g.playlist_external_id,
            g.playlist_title,
            p.quarantine_album_id,
            CASE WHEN g.category_slug = p_category_slug THEN 1 ELSE 0 END AS exact_match,
            g.weight,
            p.priority,
            p.current_videos
        FROM video_playlist_graph g
        JOIN video_hosting_pools p ON p.id = g.pool_id
        WHERE g.enabled
          AND p.enabled
          AND p.token_ciphertext IS NOT NULL
          AND p.current_videos < p.max_videos
          AND g.purpose = p_purpose
          AND g.category_slug IN (p_category_slug, '')
          AND (p_provider = '' OR p.provider = p_provider)
    ),
    fallback_pool AS (
        SELECT
            p.id AS pool_id,
            p.provider,
            p.owner_id,
            ''::text AS playlist_external_id,
            ''::text AS playlist_title,
            p.quarantine_album_id,
            -1 AS exact_match,
            0 AS weight,
            p.priority,
            p.current_videos
        FROM video_hosting_pools p
        WHERE p.enabled
          AND p.token_ciphertext IS NOT NULL
          AND p.current_videos < p.max_videos
          AND (p_provider = '' OR p.provider = p_provider)
    )
    SELECT pool_id, provider, owner_id, playlist_external_id, playlist_title, quarantine_album_id
    FROM (
        SELECT * FROM candidate_edges
        UNION ALL
        SELECT * FROM fallback_pool
    ) combined
    ORDER BY exact_match DESC, weight DESC, priority ASC, current_videos ASC
    LIMIT 1;
$$;

CREATE OR REPLACE FUNCTION resolve_autopublish_routes(
    p_source_kind   text,
    p_category_slug text
)
RETURNS TABLE(
    channel_id          uuid,
    provider            text,
    label               text,
    target_ref          text,
    delay_minutes       int,
    auto_publish        boolean
)
LANGUAGE sql
STABLE
PARALLEL SAFE
SET jit = off
AS $$
    SELECT DISTINCT ON (c.id)
        c.id,
        c.provider,
        c.label,
        c.target_ref,
        g.delay_minutes,
        g.auto_publish
    FROM autopublish_route_graph g
    JOIN autopublish_channels c ON c.id = g.channel_id
    WHERE g.enabled
      AND c.enabled
      AND g.source_kind = p_source_kind
      AND g.category_slug IN (p_category_slug, '')
      AND (c.provider = 'dzen_rss' OR c.token_ciphertext IS NOT NULL)
    ORDER BY c.id, (g.category_slug = p_category_slug) DESC, g.priority ASC;
$$;
