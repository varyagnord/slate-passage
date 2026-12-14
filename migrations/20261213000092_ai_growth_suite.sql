-- ИИ-автоматизации системного роста и SEO-превосходства над liveopencart.ru (6 инструментов)
-- PostgreSQL 19: uuidv7(), покрывающие и частичные индексы, BRIN для журналов, GIN для JSONB,
-- атомарное применение и откат предложений через before_snapshot, единый контроль бюджета токенов.

INSERT INTO permissions (code, description)
VALUES ('ai_growth.manage', 'Управление 6 ИИ-инструментами SEO-роста, A/B-тестами и радаром ниш')
ON CONFLICT (code) DO NOTHING;

-- 1. Реестр и расписание 6 инструментов ИИ-роста (индивидуальное управление в /admin/ai-growth)
CREATE TABLE ai_growth_tools (
    tool_key            TEXT PRIMARY KEY
                        CHECK (tool_key IN (
                            'search_gap_miner',
                            'release_enricher',
                            'qa_harvester',
                            'ctr_ab_optimizer',
                            'graph_linker',
                            'niche_radar'
                        )),
    display_name        TEXT NOT NULL CHECK (char_length(display_name) BETWEEN 3 AND 120),
    enabled             BOOLEAN NOT NULL DEFAULT false,
    auto_apply          BOOLEAN NOT NULL DEFAULT false,
    cadence_hours       INT NOT NULL DEFAULT 24 CHECK (cadence_hours BETWEEN 1 AND 720),
    max_items_per_run   INT NOT NULL DEFAULT 10 CHECK (max_items_per_run BETWEEN 1 AND 100),
    daily_budget_tokens INT NOT NULL DEFAULT 25000 CHECK (daily_budget_tokens BETWEEN 1000 AND 2000000),
    min_confidence      SMALLINT NOT NULL DEFAULT 75 CHECK (min_confidence BETWEEN 0 AND 100),
    settings            JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(settings) = 'object'),
    last_run_at         TIMESTAMPTZ,
    next_run_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_status         TEXT NOT NULL DEFAULT 'idle'
                        CHECK (last_status IN ('idle', 'running', 'done', 'failed', 'skipped')),
    last_summary        TEXT NOT NULL DEFAULT '',
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Частичный индекс для мгновенного поиска готовых к запуску инструментов в фоновом воркере (0 скан выключенных)
CREATE INDEX idx_ai_growth_tools_due
    ON ai_growth_tools (next_run_at ASC)
    WHERE enabled = true;

-- 2. Журнал запусков и расхода токенов (для суточного лимита и аудита)
CREATE TABLE ai_growth_runs (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    tool_key            TEXT NOT NULL REFERENCES ai_growth_tools (tool_key) ON DELETE CASCADE,
    trigger_source      TEXT NOT NULL CHECK (trigger_source IN ('scheduled', 'manual')),
    actor_id            UUID REFERENCES users (id) ON DELETE SET NULL,
    status              TEXT NOT NULL DEFAULT 'running'
                        CHECK (status IN ('running', 'done', 'failed', 'skipped')),
    items_scanned       INT NOT NULL DEFAULT 0 CHECK (items_scanned >= 0),
    proposals_created   INT NOT NULL DEFAULT 0 CHECK (proposals_created >= 0),
    auto_applied        INT NOT NULL DEFAULT 0 CHECK (auto_applied >= 0),
    tokens_used         INT NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    duration_ms         INT NOT NULL DEFAULT 0 CHECK (duration_ms >= 0),
    summary             TEXT NOT NULL DEFAULT '',
    error_message       TEXT,
    started_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at         TIMESTAMPTZ
);

-- Покрывающий индекс для отображения последних запусков по инструменту
CREATE INDEX idx_ai_growth_runs_tool_recent
    ON ai_growth_runs (tool_key, started_at DESC)
    INCLUDE (status, items_scanned, proposals_created, tokens_used, duration_ms);

-- Частичный индекс для мгновенного расчёта суточного бюджета токенов по инструменту
CREATE INDEX idx_ai_growth_runs_daily_budget
    ON ai_growth_runs (tool_key, started_at DESC)
    INCLUDE (tokens_used)
    WHERE status IN ('running', 'done');

-- BRIN-индекс для компактного хранения и ретроспективной очистки старых логов
CREATE INDEX idx_ai_growth_runs_started_brin
    ON ai_growth_runs USING brin (started_at);

-- 3. Единая очередь предложений с превью До/После и атомарным откатом (before_snapshot)
CREATE TABLE ai_growth_proposals (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    tool_key            TEXT NOT NULL REFERENCES ai_growth_tools (tool_key) ON DELETE CASCADE,
    run_id              UUID REFERENCES ai_growth_runs (id) ON DELETE SET NULL,
    dedup_key           TEXT NOT NULL CHECK (char_length(dedup_key) BETWEEN 1 AND 240),
    target_type         TEXT NOT NULL CHECK (target_type IN (
                            'module',
                            'integration_hub',
                            'docs_page',
                            'blog_post',
                            'module_relation',
                            'ctr_experiment',
                            'niche_brief'
                        )),
    target_module_id    UUID REFERENCES modules (id) ON DELETE CASCADE,
    target_path         TEXT NOT NULL DEFAULT '' CHECK (char_length(target_path) <= 240),
    title               TEXT NOT NULL CHECK (char_length(title) BETWEEN 3 AND 240),
    summary             TEXT NOT NULL DEFAULT '' CHECK (char_length(summary) <= 1000),
    confidence          SMALLINT NOT NULL DEFAULT 80 CHECK (confidence BETWEEN 0 AND 100),
    impact_score        SMALLINT NOT NULL DEFAULT 70 CHECK (impact_score BETWEEN 0 AND 100),
    payload             JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(payload) = 'object'),
    before_snapshot     JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(before_snapshot) = 'object'),
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'applied', 'rejected', 'rolled_back')),
    reviewer_id         UUID REFERENCES users (id) ON DELETE SET NULL,
    review_note         TEXT NOT NULL DEFAULT '' CHECK (char_length(review_note) <= 500),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    reviewed_at         TIMESTAMPTZ,
    applied_at          TIMESTAMPTZ
);

-- Защита от дублирования активных предложений по одному ключу дедупликации
CREATE UNIQUE INDEX idx_ai_growth_proposals_dedup_active
    ON ai_growth_proposals (tool_key, dedup_key)
    WHERE status = 'pending';

-- Основной индекс очереди модерации в /admin/ai-growth (сортировка по приоритету и свежести)
CREATE INDEX idx_ai_growth_proposals_queue
    ON ai_growth_proposals (status, tool_key, impact_score DESC, created_at DESC);

-- Быстрая выборка предложений по конкретному модулю (для карточки и отката)
CREATE INDEX idx_ai_growth_proposals_module
    ON ai_growth_proposals (target_module_id, status, created_at DESC)
    WHERE target_module_id IS NOT NULL;

-- GIN-индекс по JSONB payload (для фильтрации по интеграциям, slug и ключам)
CREATE INDEX idx_ai_growth_proposals_payload_gin
    ON ai_growth_proposals USING gin (payload jsonb_path_ops);

-- 4. A/B-эксперименты CTR-сниппетов (Инструмент #4: CTR Snippet A/B Optimizer)
CREATE TABLE ai_ctr_experiments (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id               UUID NOT NULL REFERENCES modules (id) ON DELETE CASCADE,
    lang                    TEXT NOT NULL DEFAULT 'ru' CHECK (lang IN ('ru', 'en', 'uk', 'kk', 'be')),
    target_path             TEXT NOT NULL CHECK (char_length(target_path) BETWEEN 1 AND 240),
    baseline_title          TEXT NOT NULL DEFAULT '' CHECK (char_length(baseline_title) <= 160),
    baseline_description    TEXT NOT NULL DEFAULT '' CHECK (char_length(baseline_description) <= 400),
    variant_title           TEXT NOT NULL CHECK (char_length(variant_title) BETWEEN 5 AND 160),
    variant_description     TEXT NOT NULL CHECK (char_length(variant_description) BETWEEN 10 AND 400),
    baseline_impressions    INT NOT NULL DEFAULT 0 CHECK (baseline_impressions >= 0),
    baseline_clicks         INT NOT NULL DEFAULT 0 CHECK (baseline_clicks >= 0),
    baseline_ctr_bps        INT NOT NULL DEFAULT 0 CHECK (baseline_ctr_bps BETWEEN 0 AND 10000),
    baseline_position_x10   INT NOT NULL DEFAULT 0 CHECK (baseline_position_x10 >= 0),
    variant_impressions     INT NOT NULL DEFAULT 0 CHECK (variant_impressions >= 0),
    variant_clicks          INT NOT NULL DEFAULT 0 CHECK (variant_clicks >= 0),
    variant_ctr_bps         INT NOT NULL DEFAULT 0 CHECK (variant_ctr_bps BETWEEN 0 AND 10000),
    variant_position_x10    INT NOT NULL DEFAULT 0 CHECK (variant_position_x10 >= 0),
    status                  TEXT NOT NULL DEFAULT 'running'
                            CHECK (status IN ('running', 'won', 'reverted', 'cancelled')),
    proposal_id             UUID REFERENCES ai_growth_proposals (id) ON DELETE SET NULL,
    started_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    ends_at                 TIMESTAMPTZ NOT NULL DEFAULT (now() + INTERVAL '14 days'),
    concluded_at            TIMESTAMPTZ
);

-- Гарантия: не более одного активного CTR-эксперимента на (модуль, язык) + быстрый lookup в L1-кэше
CREATE UNIQUE INDEX idx_ai_ctr_experiments_running_module
    ON ai_ctr_experiments (module_id, lang)
    INCLUDE (variant_title, variant_description)
    WHERE status = 'running';

-- Быстрый поиск завершённых по сроку экспериментов в фоновом воркере
CREATE INDEX idx_ai_ctr_experiments_due
    ON ai_ctr_experiments (ends_at ASC)
    WHERE status = 'running';

-- 5. Обезличенные сигналы вопросов из docs.miropencart.ru (Инструмент #3: Q&A Harvester)
CREATE TABLE ai_docs_question_signals (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id       UUID NOT NULL REFERENCES modules (id) ON DELETE CASCADE,
    lang            TEXT NOT NULL DEFAULT 'ru' CHECK (lang IN ('ru', 'en', 'uk', 'kk', 'be')),
    question_hash   TEXT NOT NULL CHECK (char_length(question_hash) = 64),
    question_text   TEXT NOT NULL CHECK (char_length(question_text) BETWEEN 5 AND 400),
    asked_count     INT NOT NULL DEFAULT 1 CHECK (asked_count >= 1),
    last_asked_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    clustered_at    TIMESTAMPTZ
);

CREATE UNIQUE INDEX idx_ai_docs_question_signals_dedup
    ON ai_docs_question_signals (module_id, lang, question_hash);

-- Частичный индекс для мгновенного отбора необработанных частых вопросов
CREATE INDEX idx_ai_docs_question_signals_unclustered
    ON ai_docs_question_signals (module_id, asked_count DESC, last_asked_at DESC)
    WHERE clustered_at IS NULL;

-- 6. Радар конкурентов и «заброшенных» ниш OpenCart (Инструмент #6: Competitor & Niche Radar)
CREATE TABLE ai_competitor_watchlist (
    id                          UUID PRIMARY KEY DEFAULT uuidv7(),
    niche_slug                  TEXT NOT NULL UNIQUE
                                CHECK (niche_slug ~ '^[a-z0-9][a-z0-9-]{1,78}[a-z0-9]$'),
    niche_title                 TEXT NOT NULL CHECK (char_length(niche_title) BETWEEN 3 AND 160),
    competitor_ref              TEXT NOT NULL DEFAULT '' CHECK (char_length(competitor_ref) <= 240),
    target_builds               TEXT[] NOT NULL DEFAULT ARRAY['oc4', 'ocstore3']::text[],
    last_competitor_update      DATE,
    estimated_monthly_demand    INT NOT NULL DEFAULT 300 CHECK (estimated_monthly_demand BETWEEN 0 AND 1000000),
    opportunity_score           SMALLINT NOT NULL DEFAULT 75 CHECK (opportunity_score BETWEEN 0 AND 100),
    status                      TEXT NOT NULL DEFAULT 'watching'
                                CHECK (status IN ('watching', 'brief_ready', 'covered', 'archived')),
    notes                       TEXT NOT NULL DEFAULT '' CHECK (char_length(notes) <= 1000),
    created_at                  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at                  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_ai_competitor_watchlist_active
    ON ai_competitor_watchlist (status, opportunity_score DESC, updated_at DESC);

-- Дополнительные индексы на существующих таблицах для ускорения запросов 6 инструментов (0 seq-scan)
CREATE INDEX IF NOT EXISTS idx_order_items_order_module_copurchase
    ON order_items (order_id, module_id);

CREATE INDEX IF NOT EXISTS idx_module_releases_created_recent
    ON module_releases (module_id, created_at DESC)
    WHERE release_status = 'approved';

-- Начальная конфигурация всех 6 инструментов (по умолчанию выключены до явного включения в админке)
INSERT INTO ai_growth_tools (
    tool_key, display_name, enabled, auto_apply, cadence_hours,
    max_items_per_run, daily_budget_tokens, min_confidence, settings
) VALUES
    (
        'search_gap_miner',
        'Поисковый майнер хабов и спроса',
        false, false, 24, 8, 30000, 75,
        '{"min_impressions": 40, "pos_min": 4, "pos_max": 20, "max_ctr_pct": 3.5}'::jsonb
    ),
    (
        'release_enricher',
        'ИИ-обогащение релизов (.ocmod.zip -> Changelog + FAQ + SEO)',
        false, false, 12, 6, 40000, 80,
        '{"generate_changelog": true, "generate_faq": true, "generate_seo": true, "max_faq_items": 5}'::jsonb
    ),
    (
        'qa_harvester',
        'Сборщик Q&A из документации и форума в FAQ и Базу знаний',
        false, false, 24, 8, 30000, 78,
        '{"min_question_asks": 2, "include_forum_solutions": true, "draft_docs_pages": true}'::jsonb
    ),
    (
        'ctr_ab_optimizer',
        'A/B-оптимизатор CTR сниппетов (Title и Description)',
        false, false, 48, 5, 25000, 80,
        '{"experiment_days": 14, "min_impressions": 120, "min_lift_bps": 40, "auto_conclude": false}'::jsonb
    ),
    (
        'graph_linker',
        'Семантический граф связей и перелинковки',
        false, false, 24, 12, 25000, 76,
        '{"min_copurchases": 2, "link_blog_posts": true, "max_relations_per_module": 4}'::jsonb
    ),
    (
        'niche_radar',
        'Радар конкурентов и «заброшенных» ниш OpenCart',
        false, false, 72, 5, 35000, 72,
        '{"stale_months_threshold": 12, "generate_comparison_draft": true, "target_php": "8.3"}'::jsonb
    )
ON CONFLICT (tool_key) DO NOTHING;

-- Стартовые ниши OpenCart для радара конкурентов (можно редактировать и дополнять в /admin/ai-growth)
INSERT INTO ai_competitor_watchlist (
    niche_slug, niche_title, competitor_ref, target_builds,
    last_competitor_update, estimated_monthly_demand, opportunity_score, status, notes
) VALUES
    (
        'oc4-chestny-znak',
        'Маркировка «Честный ЗНАК» для OpenCart 4 и PHP 8.3',
        'liveopencart.ru (устаревшие модули только под OC 2.3/3.0)',
        ARRAY['oc4', 'ocstore3'],
        DATE '2024-03-15',
        1850,
        94,
        'watching',
        'Высокий коммерческий спрос, конкуренты не обновили под OpenCart 4 и новые требования разрешительного режима.'
    ),
    (
        'oc4-moysklad-sync',
        'Двусторонний обмен OpenCart 4 с МойСклад (остатки, заказы, УПД)',
        'liveopencart.ru (нет нативной поддержки OC 4 и PHP 8.3)',
        ARRAY['oc4', 'ocstore3'],
        DATE '2024-05-10',
        2400,
        91,
        'watching',
        'Частые запросы в каталоге; критичны webhooks, вариации товаров и передача кодов маркировки.'
    ),
    (
        'oc4-sdek-pvz-v2',
        'СДЭК API v2.0 + виджет ПВЗ и авто-накладные для OpenCart 4',
        'liveopencart.ru (часть решений всё ещё на устаревших виджетах)',
        ARRAY['oc4', 'ocstore3', 'oc3'],
        DATE '2024-08-01',
        3100,
        89,
        'watching',
        'Нужна быстрая карта ПВЗ без просадки LCP и поддержка калькуляции наложенного платежа.'
    ),
    (
        'oc4-sbp-54fz',
        'Оплата по СБП + онлайн-чеки 54-ФЗ (ФФД 1.2) для OpenCart 4',
        'liveopencart.ru (разрозненные модули без ФФД 1.2)',
        ARRAY['oc4', 'ocstore3'],
        DATE '2024-06-20',
        1620,
        87,
        'watching',
        'Экономия на эквайринге (0.4–0.7%) — сильный триггер CTR в поисковой выдаче.'
    ),
    (
        'oc4-avif-webp-turbo',
        'AVIF/WebP + Core Web Vitals ускоритель для OpenCart 3/4',
        'liveopencart.ru (только WebP, без fetchpriority и Speculation Rules)',
        ARRAY['oc4', 'ocstore3', 'oc3'],
        DATE '2024-02-11',
        1490,
        85,
        'watching',
        'Потенциал для сравнительной статьи и подборки модулей ускорения OpenCart.'
    )
ON CONFLICT (niche_slug) DO NOTHING;
