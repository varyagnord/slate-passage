-- ============================================================================
-- Мир OpenCart (miropencart.ru / docs.miropencart.ru)
-- Миграция 037: Темпоральное расписание налогового режима продавцов (PostgreSQL 19
-- WITHOUT OVERLAPS), снятие ограничения alfa_it для Контур.Эльбы B2B,
-- разметка B2C/B2B (НПД 4%/6%) и учёт операций для Журнала счетов-фактур (ст. 174 НК РФ).
-- ============================================================================

-- 1. Темпоральная история налогового режима / ставки НДС продавца
CREATE TABLE IF NOT EXISTS seller_tax_schedules (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    seller_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tax_regime TEXT NOT NULL CHECK (
        tax_regime IN ('npd', 'usn_no_vat', 'usn_vat_5', 'usn_vat_7', 'osno_vat_20', 'osno_vat_22')
    ),
    vat_code INT CHECK (vat_code IS NULL OR vat_code IN (0, 5, 7, 10, 20, 22)),
    valid_during TSTZRANGE NOT NULL CHECK (
        NOT isempty(valid_during) AND lower_inc(valid_during) AND NOT upper_inc(valid_during)
    ),
    source TEXT NOT NULL DEFAULT 'seller_cabinet' CHECK (
        source IN ('onboarding', 'seller_cabinet', 'admin_fiscal', 'migration_backfill')
    ),
    created_by UUID REFERENCES users(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT seller_tax_no_overlap
        UNIQUE (seller_id, valid_during WITHOUT OVERLAPS)
);

CREATE INDEX IF NOT EXISTS idx_seller_tax_schedules_lookup
    ON seller_tax_schedules USING GIST (seller_id, valid_during);

-- Обратное заполнение из marketplace_seller_fiscal и seller_profiles
INSERT INTO seller_tax_schedules (seller_id, tax_regime, vat_code, valid_during, source)
SELECT
    f.seller_id,
    CASE
        WHEN sp.tax_regime IN ('npd', 'usn_no_vat', 'usn_vat_5', 'usn_vat_7', 'osno_vat_20', 'osno_vat_22')
            THEN sp.tax_regime
        WHEN sp.legal_type = 'self_employed_npd' THEN 'npd'
        WHEN f.vat_code = 5 THEN 'usn_vat_5'
        WHEN f.vat_code = 7 THEN 'usn_vat_7'
        WHEN f.vat_code = 20 THEN 'osno_vat_20'
        WHEN f.vat_code = 22 THEN 'osno_vat_22'
        ELSE 'usn_no_vat'
    END,
    CASE WHEN sp.legal_type = 'self_employed_npd' THEN NULL ELSE f.vat_code END,
    tstzrange('2026-01-01 00:00:00+03', NULL, '[)'),
    'migration_backfill'
FROM marketplace_seller_fiscal f
LEFT JOIN seller_profiles sp ON sp.user_id = f.seller_id
WHERE NOT EXISTS (
    SELECT 1 FROM seller_tax_schedules sts WHERE sts.seller_id = f.seller_id
);

-- 2. Разделение покупателей на B2C (физлица — 4% НПД) и B2B (ЮЛ/ИП — 6% НПД и УПД)
ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS buyer_kind TEXT NOT NULL DEFAULT 'b2c_individual'
        CHECK (buyer_kind IN ('b2c_individual', 'b2b_entity'));

UPDATE orders o
SET buyer_kind = 'b2b_entity'
WHERE o.provider = 'bank_invoice'
   OR EXISTS (SELECT 1 FROM business_orders b WHERE b.order_id = o.id);

-- 3. Снимок ставки НДС и флага необходимости квартального Журнала счетов-фактур (ч. 1 и ч. 2 ст. 174 НК РФ)
ALTER TABLE order_items
    ADD COLUMN IF NOT EXISTS applied_vat_code INT
        CHECK (applied_vat_code IS NULL OR applied_vat_code IN (0, 5, 7, 10, 20, 22)),
    ADD COLUMN IF NOT EXISTS requires_agent_vat_journal BOOLEAN NOT NULL DEFAULT false;

CREATE INDEX IF NOT EXISTS idx_order_items_agent_vat_journal
    ON order_items (order_id, seller_id)
    WHERE requires_agent_vat_journal;

-- 4. Разделение 100% налоговой базы НПД в ежемесячных отчётах агента (4% физлица / 6% ЮЛ и ИП)
ALTER TABLE monthly_agent_reports
    ADD COLUMN IF NOT EXISTS b2c_gross_kopecks BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS b2b_gross_kopecks BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS npd_4pct_estimate_kopecks BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS npd_6pct_estimate_kopecks BIGINT NOT NULL DEFAULT 0;

-- 5. Восстанавливаем ставку nds7 в ограничении elba_module_profiles (исправление миграции 030)
ALTER TABLE elba_module_profiles DROP CONSTRAINT IF EXISTS elba_module_profiles_vat_check;
ALTER TABLE elba_module_profiles ADD CONSTRAINT elba_module_profiles_vat_check
    CHECK (vat IN ('withoutNds', 'nds0', 'nds5', 'nds7', 'nds10', 'nds20', 'nds22'));
