-- Patch v39: Site News & Blog Digest Email Subscriptions, RFC 8058 One-Click Unsubscribe,
-- 152-FZ / 38-FZ Double Opt-In Consent Audit, PG19 Covering/Partial Indexes,
-- Recursive Co-Occurrence Graph Module Recommendations, and PG LISTEN/NOTIFY Live Bus.

SET LOCAL lock_timeout = '5s';

-- 1. Global singleton newsletter & digest runtime configuration
CREATE TABLE IF NOT EXISTS newsletter_settings (
    id                      SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled                 BOOLEAN NOT NULL DEFAULT true,
    auto_weekly_digest      BOOLEAN NOT NULL DEFAULT true,
    digest_weekday          SMALLINT NOT NULL DEFAULT 5 CHECK (digest_weekday BETWEEN 1 AND 7),
    digest_hour_msk         SMALLINT NOT NULL DEFAULT 10 CHECK (digest_hour_msk BETWEEN 0 AND 23),
    batch_size              INT NOT NULL DEFAULT 40 CHECK (batch_size BETWEEN 1 AND 500),
    max_per_minute          INT NOT NULL DEFAULT 60 CHECK (max_per_minute BETWEEN 1 AND 1000),
    inactive_pause_days     INT NOT NULL DEFAULT 90 CHECK (inactive_pause_days BETWEEN 14 AND 365),
    include_graph_modules   BOOLEAN NOT NULL DEFAULT true,
    sender_name             TEXT NOT NULL DEFAULT 'Мир OpenCart · Дайджест'
                            CHECK (char_length(btrim(sender_name)) BETWEEN 2 AND 96),
    reply_to_email          TEXT NOT NULL DEFAULT ''
                            CHECK (char_length(reply_to_email) <= 254),
    telegram_channel_url    TEXT NOT NULL DEFAULT 'https://t.me/miropencart'
                            CHECK (telegram_channel_url = '' OR telegram_channel_url ~ '^https://'),
    max_channel_url         TEXT NOT NULL DEFAULT ''
                            CHECK (max_channel_url = '' OR max_channel_url ~ '^https://'),
    updated_by              UUID REFERENCES users(id) ON DELETE SET NULL,
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO newsletter_settings (id)
VALUES (1)
ON CONFLICT (id) DO NOTHING;

-- 2. Subscribers (supports both Double Opt-In guests and authenticated accounts)
CREATE TABLE IF NOT EXISTS newsletter_subscriptions (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id                 UUID UNIQUE REFERENCES users(id) ON DELETE SET NULL,
    email                   TEXT NOT NULL UNIQUE
                            CHECK (email = lower(btrim(email)) AND char_length(email) BETWEEN 5 AND 254),
    status                  TEXT NOT NULL DEFAULT 'pending'
                            CHECK (status IN ('pending', 'active', 'paused', 'unsubscribed', 'bounced', 'complained')),
    topic_digest_blog       BOOLEAN NOT NULL DEFAULT true,
    topic_site_news         BOOLEAN NOT NULL DEFAULT true,
    topic_exchange_demand   BOOLEAN NOT NULL DEFAULT false,
    cadence                 TEXT NOT NULL DEFAULT 'weekly'
                            CHECK (cadence IN ('weekly', 'instant')),
    lang                    TEXT NOT NULL DEFAULT 'ru'
                            CHECK (char_length(lang) BETWEEN 2 AND 8),
    source_surface          TEXT NOT NULL DEFAULT 'blog_article'
                            CHECK (source_surface IN (
                                'blog_article', 'inline_guide', 'blog_index', 'news_index',
                                'footer', 'account_prefs', 'seller_prefs', 'register',
                                'checkout_done', 'admin_manual'
                            )),
    consent_version         TEXT NOT NULL DEFAULT '2026-12-v1'
                            CHECK (char_length(consent_version) BETWEEN 2 AND 32),
    consent_given_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    confirmed_at            TIMESTAMPTZ,
    confirm_token           UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    confirm_expires_at      TIMESTAMPTZ,
    unsubscribe_token       UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    unsubscribed_at         TIMESTAMPTZ,
    last_sent_at            TIMESTAMPTZ,
    last_engaged_at         TIMESTAMPTZ,
    bounce_count            SMALLINT NOT NULL DEFAULT 0 CHECK (bounce_count >= 0),
    last_error              TEXT NOT NULL DEFAULT '' CHECK (char_length(last_error) <= 500),
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- PG19 Covering & Partial Indexes for Index-Only Scans on active delivery selection and account lookups
CREATE INDEX IF NOT EXISTS idx_nl_subs_active_topics_cov
    ON newsletter_subscriptions (status, cadence, updated_at DESC)
    INCLUDE (user_id, email, topic_digest_blog, topic_site_news, topic_exchange_demand, unsubscribe_token, lang, last_engaged_at)
    WHERE status = 'active';

CREATE INDEX IF NOT EXISTS idx_nl_subs_user_cov
    ON newsletter_subscriptions (user_id)
    INCLUDE (status, email, topic_digest_blog, topic_site_news, topic_exchange_demand, cadence, confirmed_at, unsubscribe_token)
    WHERE user_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_nl_subs_created_status_cov
    ON newsletter_subscriptions (created_at DESC)
    INCLUDE (status, source_surface, topic_digest_blog, topic_site_news);

-- 3. Newsletter issues (weekly digests, platform news flashes, custom broadcasts)
CREATE TABLE IF NOT EXISTS newsletter_issues (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    kind                    TEXT NOT NULL
                            CHECK (kind IN ('weekly_digest', 'site_news', 'exchange_demand', 'custom')),
    status                  TEXT NOT NULL DEFAULT 'draft'
                            CHECK (status IN ('draft', 'scheduled', 'sending', 'sent', 'cancelled')),
    iso_week_key            TEXT,
    subject                 TEXT NOT NULL CHECK (char_length(btrim(subject)) BETWEEN 3 AND 180),
    preheader               TEXT NOT NULL DEFAULT '' CHECK (char_length(preheader) <= 220),
    intro_md                TEXT NOT NULL DEFAULT '' CHECK (char_length(intro_md) <= 4000),
    items_json              JSONB NOT NULL DEFAULT '[]'::jsonb,
    fallback_modules_json   JSONB NOT NULL DEFAULT '[]'::jsonb,
    utm_campaign            TEXT NOT NULL DEFAULT '' CHECK (char_length(utm_campaign) <= 80),
    scheduled_for           TIMESTAMPTZ,
    started_at              TIMESTAMPTZ,
    completed_at            TIMESTAMPTZ,
    target_count            INT NOT NULL DEFAULT 0 CHECK (target_count >= 0),
    sent_count              INT NOT NULL DEFAULT 0 CHECK (sent_count >= 0),
    failed_count            INT NOT NULL DEFAULT 0 CHECK (failed_count >= 0),
    skipped_count           INT NOT NULL DEFAULT 0 CHECK (skipped_count >= 0),
    created_by              UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- At most one automatic weekly digest per ISO week (idempotency guard for background scheduler)
CREATE UNIQUE INDEX IF NOT EXISTS idx_nl_issues_weekly_once
    ON newsletter_issues (iso_week_key)
    WHERE kind = 'weekly_digest' AND iso_week_key IS NOT NULL AND status <> 'cancelled';

CREATE INDEX IF NOT EXISTS idx_nl_issues_recent_cov
    ON newsletter_issues (created_at DESC)
    INCLUDE (kind, status, subject, target_count, sent_count, failed_count, skipped_count, scheduled_for, completed_at);

-- 4. Delivery outbox with FOR UPDATE SKIP LOCKED lease support
CREATE TABLE IF NOT EXISTS newsletter_deliveries (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    issue_id                UUID NOT NULL REFERENCES newsletter_issues(id) ON DELETE CASCADE,
    subscription_id         UUID NOT NULL REFERENCES newsletter_subscriptions(id) ON DELETE CASCADE,
    status                  TEXT NOT NULL DEFAULT 'queued'
                            CHECK (status IN ('queued', 'sending', 'sent', 'failed', 'skipped', 'bounced')),
    recommended_modules_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    attempts                SMALLINT NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    lease_until             TIMESTAMPTZ,
    next_retry_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at                 TIMESTAMPTZ,
    last_error              TEXT NOT NULL DEFAULT '' CHECK (char_length(last_error) <= 500),
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (issue_id, subscription_id)
);

CREATE INDEX IF NOT EXISTS idx_nl_deliveries_claim
    ON newsletter_deliveries (next_retry_at ASC, id ASC)
    INCLUDE (issue_id, subscription_id, attempts)
    WHERE status IN ('queued', 'failed');

CREATE INDEX IF NOT EXISTS idx_nl_deliveries_sending_lease
    ON newsletter_deliveries (lease_until ASC)
    WHERE status = 'sending';

CREATE INDEX IF NOT EXISTS idx_nl_deliveries_issue_status_cov
    ON newsletter_deliveries (issue_id, status)
    INCLUDE (sent_at);

-- 5. PG19 Recursive Co-Occurrence Graph + Store CMS Compatibility Module Recommendations
-- Traverses 2 hops across favorite_pairs from the user's favorites, blends with verified
-- module_compatibility_evidence matching the user's customer_stores (OpenCart/ocStore version)
-- and reading_list intent, and gracefully falls back to top catalog modules for guests.
CREATE OR REPLACE FUNCTION newsletter_recommend_modules(
    p_user_id UUID,
    p_limit   INT DEFAULT 2
)
RETURNS JSONB
LANGUAGE sql
STABLE
AS $$
    WITH RECURSIVE
    seed_favs AS (
        SELECT module_id
        FROM customer_favorites
        WHERE p_user_id IS NOT NULL AND user_id = p_user_id
        ORDER BY saved_at DESC
        LIMIT 8
    ),
    graph_walk(module_id, depth, weight, visited) AS (
        SELECT fp.rhs, 1, fp.support::double precision, ARRAY[fp.lhs, fp.rhs]
        FROM seed_favs sf
        JOIN favorite_pairs fp ON fp.lhs = sf.module_id
        UNION ALL
        SELECT fp.rhs, gw.depth + 1, gw.weight * 0.45 + fp.support::double precision * 0.25, gw.visited || fp.rhs
        FROM graph_walk gw
        JOIN favorite_pairs fp ON fp.lhs = gw.module_id
        WHERE gw.depth < 2
          AND NOT (fp.rhs = ANY(gw.visited))
    ),
    graph_scores AS (
        SELECT module_id, sum(weight) AS graph_score
        FROM graph_walk
        WHERE module_id NOT IN (SELECT module_id FROM seed_favs)
        GROUP BY module_id
    ),
    store_compat AS (
        SELECT
            mce.module_id,
            max(CASE WHEN mce.status = 'verified' THEN 45.0 ELSE 18.0 END) AS compat_score,
            max(cs.cms_family || ' ' || cs.cms_version) AS matched_cms
        FROM customer_stores cs
        JOIN module_compatibility_evidence mce
          ON mce.cms_family = cs.cms_family
         AND mce.cms_version = cs.cms_version
         AND mce.status IN ('verified', 'declared')
        WHERE p_user_id IS NOT NULL AND cs.user_id = p_user_id
        GROUP BY mce.module_id
    ),
    ranked AS (
        SELECT
            m.id,
            m.slug,
            m.title,
            m.short_summary,
            m.is_free,
            m.price_kopecks,
            coalesce(gs.graph_score, 0.0) + coalesce(sc.compat_score, 0.0) AS score,
            CASE
                WHEN sc.matched_cms IS NOT NULL THEN 'Проверено для вашего ' || sc.matched_cms
                WHEN gs.graph_score IS NOT NULL THEN 'Часто выбирают вместе с вашим избранным'
                ELSE 'Рекомендация каталога Мир OpenCart'
            END AS reason
        FROM modules m
        LEFT JOIN graph_scores gs ON gs.module_id = m.id
        LEFT JOIN store_compat sc ON sc.module_id = m.id
        WHERE m.status = 'published'
          AND NOT m.is_demo
          AND m.id NOT IN (SELECT module_id FROM seed_favs)
        ORDER BY
            (coalesce(gs.graph_score, 0.0) + coalesce(sc.compat_score, 0.0)) DESC,
            m.updated_at DESC
        LIMIT greatest(1, least(coalesce(p_limit, 2), 4))
    )
    SELECT coalesce(
        jsonb_agg(
            jsonb_build_object(
                'slug', r.slug,
                'title', r.title,
                'summary', r.short_summary,
                'is_free', r.is_free,
                'price_kopecks', r.price_kopecks,
                'reason', r.reason
            )
            ORDER BY r.score DESC
        ),
        '[]'::jsonb
    )
    FROM ranked r;
$$;

-- 6. PostgreSQL LISTEN/NOTIFY real-time bus trigger for /admin/newsletter SSE
CREATE OR REPLACE FUNCTION notify_newsletter_live()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_notify(
        'miro_newsletter_live',
        json_build_object(
            'table', TG_TABLE_NAME,
            'op', TG_OP,
            'id', COALESCE(NEW.id, OLD.id)
        )::text
    );
    RETURN COALESCE(NEW, OLD);
END;
$$;

DROP TRIGGER IF EXISTS trg_notify_newsletter_issues ON newsletter_issues;
CREATE TRIGGER trg_notify_newsletter_issues
    AFTER INSERT OR UPDATE OF status, sent_count, failed_count, target_count ON newsletter_issues
    FOR EACH ROW
    EXECUTE FUNCTION notify_newsletter_live();

DROP TRIGGER IF EXISTS trg_notify_newsletter_subs ON newsletter_subscriptions;
CREATE TRIGGER trg_notify_newsletter_subs
    AFTER INSERT OR UPDATE OF status, topic_digest_blog, topic_site_news, topic_exchange_demand ON newsletter_subscriptions
    FOR EACH ROW
    EXECUTE FUNCTION notify_newsletter_live();

-- 7. 152-FZ Cascade Cleanup on User Anonymization
CREATE OR REPLACE FUNCTION clear_anonymized_newsletter()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    UPDATE newsletter_subscriptions
       SET user_id = NULL,
           email = 'anonymized-' || id::text || '@invalid.local',
           status = 'unsubscribed',
           topic_digest_blog = false,
           topic_site_news = false,
           topic_exchange_demand = false,
           unsubscribed_at = coalesce(unsubscribed_at, now()),
           updated_at = now()
     WHERE user_id = NEW.id;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_clear_anonymized_newsletter ON users;
CREATE TRIGGER trg_clear_anonymized_newsletter
    AFTER UPDATE OF is_anonymized ON users
    FOR EACH ROW
    WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
    EXECUTE FUNCTION clear_anonymized_newsletter();
