-- ============================================================================
-- Мир OpenCart (miropencart.ru / docs.miropencart.ru)
-- Миграция 001: Схема БД на базе современных возможностей PostgreSQL 19 / 18 / 17
-- Использует: uuidv7(), GENERATED ALWAYS AS (...) VIRTUAL, WITHOUT OVERLAPS,
--             btree_gist, pg_trgm, JSONB + GIN, FTS russian/simple, SKIP LOCKED
-- ============================================================================

CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS btree_gist;

-- 1. Настройки сайта и реквизиты площадки
CREATE TABLE site_settings (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 2. Роли и гранулярные права (RBAC)
CREATE TABLE roles (
    code TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT ''
);

CREATE TABLE permissions (
    code TEXT PRIMARY KEY,
    description TEXT NOT NULL
);

CREATE TABLE role_permissions (
    role_code TEXT NOT NULL REFERENCES roles(code) ON DELETE CASCADE,
    permission_code TEXT NOT NULL REFERENCES permissions(code) ON DELETE CASCADE,
    PRIMARY KEY (role_code, permission_code)
);

-- 3. Пользователи (покупатели, продавцы, администрация, ИИ-боты)
CREATE TABLE users (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    username TEXT NOT NULL UNIQUE,
    email TEXT UNIQUE,
    password_hash TEXT,
    display_name TEXT NOT NULL,
    avatar_url TEXT,
    bio TEXT NOT NULL DEFAULT '',
    role_code TEXT NOT NULL DEFAULT 'buyer' REFERENCES roles(code),
    preferred_lang TEXT NOT NULL DEFAULT 'ru',
    ref_code TEXT NOT NULL UNIQUE,
    referred_by_user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    is_seller BOOLEAN NOT NULL DEFAULT false,
    seller_status TEXT NOT NULL DEFAULT 'none' CHECK (seller_status IN ('none', 'pending', 'approved', 'rejected', 'suspended')),
    seller_legal_type TEXT CHECK (seller_legal_type IN ('ooo', 'ip', 'self_employed_npd')),
    seller_legal_name TEXT,
    seller_inn TEXT,
    seller_phone TEXT,
    seller_payout_details JSONB NOT NULL DEFAULT '{}'::jsonb,
    is_ai_bot BOOLEAN NOT NULL DEFAULT false,
    is_anonymized BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE user_permission_overrides (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    permission_code TEXT NOT NULL REFERENCES permissions(code) ON DELETE CASCADE,
    allowed BOOLEAN NOT NULL,
    PRIMARY KEY (user_id, permission_code)
);

-- OAuth (Яндекс ID, VK ID)
CREATE TABLE oauth_accounts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider TEXT NOT NULL CHECK (provider IN ('yandex', 'vk')),
    provider_user_id TEXT NOT NULL,
    email TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider, provider_user_id)
);

-- Passkeys (WebAuthn)
CREATE TABLE user_passkeys (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    credential_id BYTEA NOT NULL UNIQUE,
    passkey_json JSONB NOT NULL,
    device_name TEXT NOT NULL DEFAULT 'Passkey',
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 4. Справочники OpenCart / ocStore / PHP и категории
CREATE TABLE categories (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    slug TEXT NOT NULL UNIQUE,
    name_ru TEXT NOT NULL,
    translations JSONB NOT NULL DEFAULT '{}'::jsonb,
    sort_order INT NOT NULL DEFAULT 0
);

CREATE TABLE cms_builds (
    code TEXT PRIMARY KEY,
    label TEXT NOT NULL, -- OpenCart 4.x, OpenCart 3.0, ocStore 3.0, ocStore 2.3, OpenCart.PRO 2.3
    family TEXT NOT NULL, -- opencart, ocstore, opencart_pro, brocart
    sort_order INT NOT NULL DEFAULT 0
);

-- 5. Модули каталога
CREATE TABLE modules (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id UUID NOT NULL REFERENCES users(id),
    category_id UUID NOT NULL REFERENCES categories(id),
    slug TEXT NOT NULL UNIQUE,
    source_lang TEXT NOT NULL DEFAULT 'ru',
    title TEXT NOT NULL,
    short_summary TEXT NOT NULL,
    description_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    description_html TEXT NOT NULL DEFAULT '',
    cover_url TEXT,
    gallery_media JSONB NOT NULL DEFAULT '[]'::jsonb, -- [{type: image|gif|avif|video_file|embed, url, embed_provider}]
    is_free BOOLEAN NOT NULL DEFAULT false,
    price_kopecks BIGINT NOT NULL DEFAULT 0 CHECK (price_kopecks >= 0),
    -- PG 18: Виртуальные вычисляемые колонки без расхода диска
    platform_fee_kopecks BIGINT GENERATED ALWAYS AS ((price_kopecks * 15) / 100) VIRTUAL,
    seller_net_kopecks BIGINT GENERATED ALWAYS AS (price_kopecks - ((price_kopecks * 15) / 100)) VIRTUAL,
    compatible_builds TEXT[] NOT NULL DEFAULT '{}',
    compatible_php TEXT[] NOT NULL DEFAULT '{}',
    protection_type TEXT NOT NULL DEFAULT 'none' CHECK (protection_type IN ('none', 'ioncube', 'license_key', 'domain_bound', 'custom')),
    download_source TEXT NOT NULL DEFAULT 'local_archive' CHECK (download_source IN ('local_archive', 'external_url')),
    external_download_url TEXT,
    current_version TEXT NOT NULL DEFAULT '1.0.0',
    changelog_md TEXT NOT NULL DEFAULT '',
    license_type TEXT NOT NULL DEFAULT 'single_domain',
    is_featured BOOLEAN NOT NULL DEFAULT false,
    status TEXT NOT NULL DEFAULT 'pending_review' CHECK (status IN ('draft', 'pending_review', 'published', 'archived', 'rejected')),
    rating_avg NUMERIC(3,2) NOT NULL DEFAULT 0.00,
    reviews_count INT NOT NULL DEFAULT 0,
    sales_count INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_modules_fts_ru ON modules USING GIN (to_tsvector('russian', title || ' ' || short_summary));
CREATE INDEX idx_modules_trgm_title ON modules USING GIN (title gin_trgm_ops);
CREATE INDEX idx_modules_builds ON modules USING GIN (compatible_builds);
CREATE INDEX idx_modules_php ON modules USING GIN (compatible_php);
CREATE INDEX idx_modules_status_featured ON modules (status, is_featured, created_at DESC);

-- Переводы карточек модулей (12 языков)
CREATE TABLE module_translations (
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    title TEXT NOT NULL,
    short_summary TEXT NOT NULL,
    description_html TEXT NOT NULL,
    is_ai_translated BOOLEAN NOT NULL DEFAULT true,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (module_id, lang)
);

-- Граф зависимостей и совместимостей модулей (обход через WITH RECURSIVE; готово под SQL/PGQ)
CREATE TABLE module_relations (
    from_module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    to_module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    relation_type TEXT NOT NULL CHECK (relation_type IN ('requires', 'conflicts_with', 'recommended_with')),
    note TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (from_module_id, to_module_id, relation_type)
);

-- PG 18 Темпоральные ограничения: временные скидки/акции БЕЗ пересечения по времени
CREATE TABLE module_timed_discounts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    discount_percent SMALLINT NOT NULL CHECK (discount_percent BETWEEN 1 AND 90),
    active_period TSTZRANGE NOT NULL,
    CONSTRAINT no_overlapping_module_discounts EXCLUDE USING GIST (
        module_id WITH =,
        active_period WITH &&
    )
);

-- Скидки от количества лицензий
CREATE TABLE module_volume_discounts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    min_qty INT NOT NULL CHECK (min_qty >= 2),
    discount_percent SMALLINT NOT NULL CHECK (discount_percent BETWEEN 1 AND 75),
    UNIQUE (module_id, min_qty)
);

-- Релизы файлов (.ocmod.zip в object_store)
CREATE TABLE module_releases (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    version TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    file_size_bytes BIGINT NOT NULL,
    sha256_hex TEXT NOT NULL,
    security_scan_notes JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, version)
);

-- 6. Портал документации модулей (docs.miropencart.ru)
CREATE TABLE module_docs_pages (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    parent_id UUID REFERENCES module_docs_pages(id) ON DELETE SET NULL,
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    content_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    content_html TEXT NOT NULL DEFAULT '',
    sort_order INT NOT NULL DEFAULT 0,
    is_published BOOLEAN NOT NULL DEFAULT true,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, slug)
);

CREATE INDEX idx_docs_fts_ru ON module_docs_pages USING GIN (to_tsvector('russian', title || ' ' || content_html));

CREATE TABLE module_docs_translations (
    page_id UUID NOT NULL REFERENCES module_docs_pages(id) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    title TEXT NOT NULL,
    content_html TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (page_id, lang)
);

-- 7. Отзывы, рейтинг звёздочками и ответы продавца
CREATE TABLE module_reviews (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    author_id UUID NOT NULL REFERENCES users(id),
    rating SMALLINT NOT NULL CHECK (rating BETWEEN 1 AND 5),
    body TEXT NOT NULL,
    is_verified_buyer BOOLEAN NOT NULL DEFAULT false,
    seller_reply TEXT,
    seller_replied_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, author_id)
);

-- 8. Заказы, лицензии, платежи 54-ФЗ и финансовый Ledger (комиссия 15%)
CREATE TABLE orders (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    buyer_id UUID NOT NULL REFERENCES users(id),
    provider TEXT NOT NULL CHECK (provider IN ('cloudpayments', 'yookassa', 'free')),
    external_payment_id TEXT UNIQUE,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'paid', 'refunded', 'failed', 'cancelled')),
    total_kopecks BIGINT NOT NULL CHECK (total_kopecks >= 0),
    referral_user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    fiscal_receipt_status TEXT NOT NULL DEFAULT 'not_required',
    fiscal_receipt_payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    paid_at TIMESTAMPTZ
);

CREATE TABLE order_items (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    module_id UUID NOT NULL REFERENCES modules(id),
    seller_id UUID NOT NULL REFERENCES users(id),
    qty INT NOT NULL DEFAULT 1 CHECK (qty >= 1),
    unit_price_kopecks BIGINT NOT NULL,
    discount_percent SMALLINT NOT NULL DEFAULT 0,
    line_total_kopecks BIGINT NOT NULL,
    platform_fee_kopecks BIGINT NOT NULL, -- 15%
    seller_net_kopecks BIGINT NOT NULL,   -- 85%
    license_key TEXT,
    bound_domains TEXT[] NOT NULL DEFAULT '{}',
    downloads_count INT NOT NULL DEFAULT 0,
    first_downloaded_at TIMESTAMPTZ
);

-- Неизменяемый финансовый журнал (Ledger)
CREATE TABLE ledger_entries (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID REFERENCES users(id), -- NULL = счёт площадки ООО «АЛЬФА - ИТ»
    order_id UUID REFERENCES orders(id),
    entry_type TEXT NOT NULL CHECK (entry_type IN (
        'order_gross', 'platform_fee_15pct', 'seller_pending_credit',
        'hold_release', 'referral_reward', 'refund_debit', 'payout_withdrawal'
    )),
    amount_kopecks BIGINT NOT NULL, -- положительное = кредит, отрицательное = дебет
    available_after TIMESTAMPTZ NOT NULL DEFAULT now(),
    idempotency_key TEXT NOT NULL UNIQUE,
    note TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_ledger_user_avail ON ledger_entries (user_id, available_after);

-- 9. Личная переписка покупатель <-> продавец (обязательная привязка к карточке module_id)
CREATE TABLE conversations (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    module_id UUID NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    buyer_id UUID NOT NULL REFERENCES users(id),
    seller_id UUID NOT NULL REFERENCES users(id),
    has_purchased BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (module_id, buyer_id, seller_id)
);

CREATE TABLE direct_messages (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    conversation_id UUID NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    sender_id UUID NOT NULL REFERENCES users(id),
    source_lang TEXT NOT NULL DEFAULT 'ru',
    body TEXT NOT NULL,
    is_read BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE direct_message_translations (
    message_id UUID NOT NULL REFERENCES direct_messages(id) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    translated_body TEXT NOT NULL,
    PRIMARY KEY (message_id, lang)
);

-- 10. Живой чат на главной + автоперевод
CREATE TABLE homepage_chat_messages (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id),
    source_lang TEXT NOT NULL DEFAULT 'ru',
    body TEXT NOT NULL,
    is_deleted BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE homepage_chat_translations (
    message_id UUID NOT NULL REFERENCES homepage_chat_messages(id) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    translated_body TEXT NOT NULL,
    PRIMARY KEY (message_id, lang)
);

-- 11. Форум на Rust
CREATE TABLE forum_categories (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    sort_order INT NOT NULL DEFAULT 0
);

CREATE TABLE forum_topics (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    category_id UUID NOT NULL REFERENCES forum_categories(id),
    author_id UUID NOT NULL REFERENCES users(id),
    module_id UUID REFERENCES modules(id) ON DELETE SET NULL,
    slug TEXT NOT NULL UNIQUE,
    source_lang TEXT NOT NULL DEFAULT 'ru',
    title TEXT NOT NULL,
    body_html TEXT NOT NULL,
    replies_count INT NOT NULL DEFAULT 0,
    views_count INT NOT NULL DEFAULT 0,
    is_pinned BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_post_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE forum_posts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    topic_id UUID NOT NULL REFERENCES forum_topics(id) ON DELETE CASCADE,
    author_id UUID NOT NULL REFERENCES users(id),
    source_lang TEXT NOT NULL DEFAULT 'ru',
    body_html TEXT NOT NULL,
    is_solution BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 12. Блог с автоматическим переводом на все 12 языков
CREATE TABLE blog_posts (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    author_id UUID NOT NULL REFERENCES users(id),
    slug TEXT NOT NULL UNIQUE,
    source_lang TEXT NOT NULL DEFAULT 'ru',
    cover_url TEXT,
    is_published BOOLEAN NOT NULL DEFAULT true,
    published_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE blog_post_translations (
    post_id UUID NOT NULL REFERENCES blog_posts(id) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    title TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    content_html TEXT NOT NULL,
    meta_title TEXT NOT NULL DEFAULT '',
    meta_description TEXT NOT NULL DEFAULT '',
    is_ai_translated BOOLEAN NOT NULL DEFAULT false,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (post_id, lang)
);

-- 13. ИИ-персоны и фоновая очередь задач (SKIP LOCKED)
CREATE TABLE ai_bot_personas (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    persona_prompt TEXT NOT NULL,
    focus_topics TEXT[] NOT NULL DEFAULT '{}',
    is_active BOOLEAN NOT NULL DEFAULT true
);

CREATE TABLE background_jobs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    job_type TEXT NOT NULL, -- translate_blog_all_langs | translate_dm | translate_chat | ai_chat_ping | ai_forum_post | release_holds
    payload JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'done', 'failed')),
    attempts INT NOT NULL DEFAULT 0,
    run_after TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_jobs_queue ON background_jobs (status, run_after) WHERE status = 'queued';

-- 14. Юридические документы, журнал согласий 152-ФЗ, запросы удаления и тикеты администрации
CREATE TABLE legal_documents (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    doc_type TEXT NOT NULL CHECK (doc_type IN ('public_offer', 'refund_policy', 'privacy_policy', 'cookie_notice')),
    version TEXT NOT NULL,
    title TEXT NOT NULL,
    body_md TEXT NOT NULL,
    is_active BOOLEAN NOT NULL DEFAULT true,
    published_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (doc_type, version)
);

CREATE TABLE user_consents (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    session_hash TEXT NOT NULL,
    doc_type TEXT NOT NULL,
    doc_version TEXT NOT NULL,
    ip_address INET,
    user_agent TEXT,
    accepted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE privacy_deletion_requests (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id),
    reason TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'completed', 'rejected')),
    requested_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

CREATE TABLE support_tickets (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    contact_email TEXT NOT NULL,
    category TEXT NOT NULL CHECK (category IN ('order_dispute', 'moderation', 'payout', 'privacy_152fz', 'partnership', 'other')),
    subject TEXT NOT NULL,
    message TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'in_progress', 'resolved', 'closed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
