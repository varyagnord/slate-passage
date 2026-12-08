-- ============================================================================
-- Мир OpenCart (miropencart.ru / docs.miropencart.ru)
-- Миграция 036: Динамические комиссии (WITHOUT OVERLAPS), онбординг авторов
-- (DaData + ФНС НПД + ПЭП 63-ФЗ), ежемесячные отчёты агента (100% база НПД)
-- и материализованная аналитика продаж в PostgreSQL 19.
-- ============================================================================

-- Accept both historical entries and the new posting types. Posted rows stay intact.
ALTER TABLE ledger_entries DROP CONSTRAINT ledger_entries_entry_type_check;
ALTER TABLE ledger_entries ADD CONSTRAINT ledger_entries_entry_type_check CHECK (entry_type IN (
    'order_gross', 'platform_fee_15pct', 'platform_fee', 'direct_sale_revenue',
    'seller_pending_credit', 'hold_release', 'referral_reward', 'refund_debit', 'payout_withdrawal'
));

-- 2. Расширяем legal_documents под оферту авторов, тарифы и diff-резюме изменений
ALTER TABLE legal_documents DROP CONSTRAINT IF EXISTS legal_documents_doc_type_check;
ALTER TABLE legal_documents ADD CONSTRAINT legal_documents_doc_type_check CHECK (doc_type IN (
    'public_offer', 'refund_policy', 'privacy_policy', 'cookie_notice',
    'seller_agency_offer', 'seller_tariffs', 'seller_code_warranty'
));

ALTER TABLE legal_documents
    ADD COLUMN IF NOT EXISTS body_sha256 TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS change_severity TEXT NOT NULL DEFAULT 'editorial'
        CHECK (change_severity IN ('beneficial', 'editorial', 'tariff_increase', 'major_legal_revision')),
    ADD COLUMN IF NOT EXISTS consent_policy TEXT NOT NULL DEFAULT 'none'
        CHECK (consent_policy IN ('none', 'one_click_strict', 'one_click_tacit', 'pep_strict')),
    ADD COLUMN IF NOT EXISTS summary_diff_md TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS effective_from TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN IF NOT EXISTS created_by UUID REFERENCES users(id);

CREATE INDEX IF NOT EXISTS idx_legal_docs_active_effective
    ON legal_documents (doc_type, effective_from DESC)
    WHERE is_active;

-- 3. Темпоральная таблица комиссий (приоритет: module > seller > category > global)
-- PG 18/19: UNIQUE (... , effective_period WITHOUT OVERLAPS) исключает пересечение интервалов на уровне движка БД.
CREATE TABLE IF NOT EXISTS commission_schedules (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('global', 'category', 'seller', 'module')),
    scope_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000',
    scope_priority SMALLINT GENERATED ALWAYS AS (
        CASE scope_kind
            WHEN 'module'   THEN 1
            WHEN 'seller'   THEN 2
            WHEN 'category' THEN 3
            ELSE 4
        END
    ) VIRTUAL,
    fee_bps SMALLINT NOT NULL CHECK (fee_bps BETWEEN 0 AND 5000),
    fee_percent NUMERIC(5,2) GENERATED ALWAYS AS (fee_bps::numeric / 100.0) VIRTUAL,
    effective_period TSTZRANGE NOT NULL CHECK (
        NOT isempty(effective_period) AND lower_inc(effective_period) AND NOT upper_inc(effective_period)
    ),
    tariff_doc_id UUID REFERENCES legal_documents(id) ON DELETE RESTRICT,
    consent_policy TEXT NOT NULL DEFAULT 'none'
        CHECK (consent_policy IN ('none', 'one_click_strict', 'one_click_tacit', 'pep_strict')),
    reason TEXT NOT NULL DEFAULT '',
    created_by UUID REFERENCES users(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT commission_no_time_overlap
        UNIQUE (scope_kind, scope_id, effective_period WITHOUT OVERLAPS),
    CONSTRAINT commission_global_sentinel_chk CHECK (
        (scope_kind = 'global' AND scope_id = '00000000-0000-0000-0000-000000000000') OR
        (scope_kind <> 'global' AND scope_id <> '00000000-0000-0000-0000-000000000000')
    )
);

CREATE INDEX IF NOT EXISTS idx_commission_active_lookup
    ON commission_schedules USING GIST (scope_kind, scope_id, effective_period);

-- 4. Кэш проверок DaData и ФНС (statusnpd.nalog.ru, лимит 2 req/min с IP) + доказательный архив
CREATE TABLE IF NOT EXISTS taxpayer_checks (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    inn TEXT NOT NULL CHECK (inn ~ '^\d{10}$' OR inn ~ '^\d{12}$'),
    check_kind TEXT NOT NULL CHECK (check_kind IN ('dadata_party', 'dadata_bank', 'fns_npd')),
    check_date DATE NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('active', 'liquidated', 'npd_active', 'npd_inactive', 'error')),
    raw_payload JSONB NOT NULL,
    checked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (inn, check_kind, check_date)
);

CREATE INDEX IF NOT EXISTS idx_taxpayer_checks_latest
    ON taxpayer_checks (inn, check_kind, check_date DESC)
    INCLUDE (status, checked_at);

-- 5. Профиль продавца с ДВУМЯ независимыми конечными автоматами (selling_state vs payout_state)
CREATE TABLE IF NOT EXISTS seller_profiles (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    public_brand_name TEXT NOT NULL CHECK (char_length(public_brand_name) BETWEEN 2 AND 80),
    legal_type TEXT NOT NULL CHECK (legal_type IN ('ooo', 'ip', 'self_employed_npd', 'individual_free_only')),
    inn TEXT CHECK (inn IS NULL OR inn ~ '^\d{10}$' OR inn ~ '^\d{12}$'),
    kpp TEXT,
    ogrn TEXT,
    legal_name TEXT,
    legal_address TEXT,
    director_name TEXT,
    tax_regime TEXT NOT NULL DEFAULT 'npd'
        CHECK (tax_regime IN ('npd', 'usn_no_vat', 'usn_vat_5', 'usn_vat_7', 'osno_vat_20', 'osno_vat_22', 'none')),
    payout_ciphertext BYTEA,
    payout_mask TEXT NOT NULL DEFAULT '',
    npd_own_work_confirmed_at TIMESTAMPTZ,
    edo_requested BOOLEAN NOT NULL DEFAULT false,
    edo_operator TEXT NOT NULL DEFAULT '',

    selling_state TEXT NOT NULL DEFAULT 'draft_only' CHECK (selling_state IN (
        'draft_only', 'active', 'grace_period', 'paused_awaiting_consent', 'declined_archived', 'suspended_admin'
    )),
    pending_tariff_doc_id UUID REFERENCES legal_documents(id),
    consent_deadline TIMESTAMPTZ,

    payout_state TEXT NOT NULL DEFAULT 'not_configured' CHECK (payout_state IN (
        'not_configured', 'ready', 'paused_npd_lost', 'paused_npd_check_pending', 'frozen_legal'
    )),
    payout_hold_reason TEXT NOT NULL DEFAULT '',
    last_npd_check_id UUID REFERENCES taxpayer_checks(id),

    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_seller_consent_deadline
    ON seller_profiles (consent_deadline)
    WHERE selling_state = 'grace_period' AND consent_deadline IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_seller_npd_payout_ready
    ON seller_profiles (user_id)
    WHERE legal_type = 'self_employed_npd' AND payout_state = 'ready';

-- 6. Одноразовые коды ПЭП (ст. 6 № 63-ФЗ)
CREATE TABLE IF NOT EXISTS seller_pep_challenges (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL CHECK (purpose IN ('initial_onboarding', 'major_offer_revision', 'payout_details_change')),
    destination_masked TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    offer_doc_id UUID NOT NULL REFERENCES legal_documents(id),
    offer_sha256 TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    attempts SMALLINT NOT NULL DEFAULT 0 CHECK (attempts <= 5),
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_pep_active_user
    ON seller_pep_challenges (user_id, expires_at DESC)
    WHERE consumed_at IS NULL;

-- 7. Неизменяемый (append-only) журнал подписанных заявлений и акцептов тарифов
CREATE TABLE IF NOT EXISTS seller_agreements (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    agreement_number TEXT NOT NULL UNIQUE,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    kind TEXT NOT NULL CHECK (kind IN ('joining_statement', 'tariff_acceptance', 'offer_addendum', 'tariff_decline')),
    legal_doc_id UUID NOT NULL REFERENCES legal_documents(id) ON DELETE RESTRICT,
    commission_schedule_id UUID REFERENCES commission_schedules(id) ON DELETE RESTRICT,
    doc_version TEXT NOT NULL,
    doc_sha256 TEXT NOT NULL,
    legal_type TEXT NOT NULL,
    inn TEXT,
    profile_snapshot JSONB NOT NULL,
    fns_check_id UUID REFERENCES taxpayer_checks(id) ON DELETE RESTRICT,
    sign_method TEXT NOT NULL CHECK (sign_method IN ('pep_email_code', 'pep_sms_code', 'passkey', 'cabinet_one_click', 'tacit_after_notice')),
    pep_challenge_id UUID REFERENCES seller_pep_challenges(id) ON DELETE RESTRICT,
    ip_address INET,
    user_agent TEXT NOT NULL DEFAULT '',
    pdf_bytes BYTEA CHECK (pdf_bytes IS NULL OR octet_length(pdf_bytes) BETWEEN 64 AND 8388608),
    pdf_sha256 TEXT,
    signed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_seller_agreements_user_doc
    ON seller_agreements (user_id, legal_doc_id, signed_at DESC)
    INCLUDE (kind, sign_method, agreement_number);

-- 8. Снимок применённой ставки в каждой позиции заказа
ALTER TABLE order_items
    ADD COLUMN IF NOT EXISTS applied_fee_bps SMALLINT NOT NULL DEFAULT 1500 CHECK (applied_fee_bps BETWEEN 0 AND 5000),
    ADD COLUMN IF NOT EXISTS commission_schedule_id UUID REFERENCES commission_schedules(id),
    ADD COLUMN IF NOT EXISTS seller_agreement_id UUID REFERENCES seller_agreements(id);

CREATE INDEX IF NOT EXISTS idx_order_items_seller_fee
    ON order_items (seller_id, order_id)
    INCLUDE (line_total_kopecks, applied_fee_bps, platform_fee_kopecks, seller_net_kopecks);

-- 9. Ежемесячные отчёты агента (с полной базой 100% для "Моего налога" самозанятых по 422-ФЗ)
CREATE TABLE IF NOT EXISTS monthly_agent_reports (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    report_month DATE NOT NULL CHECK (date_trunc('month', report_month) = report_month),
    legal_type TEXT NOT NULL,
    orders_count INT NOT NULL,
    npd_tax_base_kopecks BIGINT NOT NULL,
    gross_sales_kopecks BIGINT NOT NULL,
    refunds_kopecks BIGINT NOT NULL,
    platform_fee_kopecks BIGINT NOT NULL,
    seller_net_kopecks BIGINT NOT NULL,
    rate_breakdown JSONB NOT NULL DEFAULT '[]'::jsonb,
    pdf_bytes BYTEA,
    pdf_sha256 TEXT,
    generated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (seller_id, report_month)
);

-- 10. Индексы и материализованное представление для мгновенной аналитики продаж (МСК)
CREATE INDEX IF NOT EXISTS idx_orders_paid_msk
    ON orders (paid_at DESC, provider)
    WHERE status = 'paid';

CREATE INDEX IF NOT EXISTS idx_orders_created_status_provider
    ON orders (created_at DESC, status, provider);

CREATE MATERIALIZED VIEW IF NOT EXISTS analytics_daily_sales AS
SELECT
    (date_trunc('day', o.paid_at AT TIME ZONE 'Europe/Moscow'))::date AS day_msk,
    o.provider,
    m.category_id,
    COALESCE(bo.is_test, false) OR COALESCE(cpo.smoke, false) AS is_test_or_smoke,
    COUNT(DISTINCT o.id) AS orders_count,
    COALESCE(SUM(oi.line_total_kopecks), 0)::bigint AS gmv_kopecks,
    COALESCE(SUM(oi.platform_fee_kopecks), 0)::bigint AS platform_fee_kopecks,
    COALESCE(SUM(oi.seller_net_kopecks), 0)::bigint AS seller_net_kopecks
FROM orders o
JOIN order_items oi ON oi.order_id = o.id
JOIN modules m ON m.id = oi.module_id
LEFT JOIN business_orders bo ON bo.order_id = o.id
LEFT JOIN cloudpayments_orders cpo ON cpo.order_id = o.id
WHERE o.status = 'paid' AND o.paid_at IS NOT NULL
GROUP BY 1, 2, 3, 4;

CREATE UNIQUE INDEX IF NOT EXISTS idx_analytics_daily_sales_pk
    ON analytics_daily_sales (day_msk, provider, category_id, is_test_or_smoke);

-- 11. Триггер неизменяемости для append-only юридических и финансовых таблиц
CREATE OR REPLACE FUNCTION forbid_immutable_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Table % is append-only: % is forbidden', TG_TABLE_NAME, TG_OP;
END;
$$;

DROP TRIGGER IF EXISTS trg_seller_agreements_immutable ON seller_agreements;
CREATE TRIGGER trg_seller_agreements_immutable
    BEFORE UPDATE OR DELETE ON seller_agreements
    FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

DROP TRIGGER IF EXISTS trg_ledger_entries_immutable ON ledger_entries;
CREATE TRIGGER trg_ledger_entries_immutable
    BEFORE UPDATE OR DELETE ON ledger_entries
    FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();
