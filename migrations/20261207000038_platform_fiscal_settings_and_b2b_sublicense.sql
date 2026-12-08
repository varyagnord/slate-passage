-- ============================================================================
-- Мир OpenCart (miropencart.ru / docs.miropencart.ru)
-- Миграция 038: Единые настройки кассы 54-ФЗ / СНО / агентской модели в админке,
-- разделение прямых продаж ООО «АЛЬФА - ИТ» (без признака агента и комиссии)
-- и сублицензионной модели (ст. 1238 ГК РФ) для B2B-продаж авторов с НДС
-- без Журнала учёта счетов-фактур.
-- ============================================================================

-- 1. Таблица настроек кассы, СНО, агентских параметров и B2B-стратегии по НДС
CREATE TABLE IF NOT EXISTS platform_fiscal_config (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    issuer_inn TEXT NOT NULL DEFAULT '2900000310',
    -- Тег 1055 ФФД 1.2: 0=ОСНО, 1=УСН Доходы, 2=УСН Доходы-Расходы, 4=ЕСХН, 5=ПСН
    kkt_taxation_system SMALLINT NOT NULL DEFAULT 1 CHECK (kkt_taxation_system BETWEEN 0 AND 5),
    -- Ставка НДС для собственных модулей ООО «АЛЬФА - ИТ» (NULL = Без НДС до порога 20 млн ₽)
    direct_vat_code INT CHECK (direct_vat_code IS NULL OR direct_vat_code IN (0, 5, 7, 10, 20, 22)),
    ffd_version TEXT NOT NULL DEFAULT '1.2' CHECK (ffd_version IN ('1.05', '1.1', '1.2')),
    require_purveyor_tags BOOLEAN NOT NULL DEFAULT true,
    default_agent_fee_bps SMALLINT NOT NULL DEFAULT 1500 CHECK (default_agent_fee_bps BETWEEN 0 AND 5000),
    npd_b2c_rate_pct SMALLINT NOT NULL DEFAULT 4 CHECK (npd_b2c_rate_pct BETWEEN 1 AND 15),
    npd_b2b_rate_pct SMALLINT NOT NULL DEFAULT 6 CHECK (npd_b2b_rate_pct BETWEEN 1 AND 15),
    npd_annual_limit_kopecks BIGINT NOT NULL DEFAULT 240000000,
    usn_vat_threshold_kopecks BIGINT NOT NULL DEFAULT 2000000000,
    agent_report_day SMALLINT NOT NULL DEFAULT 5 CHECK (agent_report_day BETWEEN 1 AND 28),
    npd_receipt_deadline_day SMALLINT NOT NULL DEFAULT 9 CHECK (npd_receipt_deadline_day BETWEEN 1 AND 28),
    payout_cycle TEXT NOT NULL DEFAULT 'monthly' CHECK (payout_cycle IN ('monthly', 'biweekly', 'on_demand')),
    vat_b2b_strategy TEXT NOT NULL DEFAULT 'sublicense_direct' CHECK (
        vat_b2b_strategy IN ('block_b2b_allow_b2c', 'sublicense_direct', 'agent_vat_journal')
    ),
    -- Доп. удержание (bps) при сублицензии от ООО «АЛЬФА - ИТ» на покрытие УСН 6% со 100% цены
    sublicense_extra_fee_bps SMALLINT NOT NULL DEFAULT 500 CHECK (sublicense_extra_fee_bps BETWEEN 0 AND 2500),
    updated_by UUID REFERENCES users(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO platform_fiscal_config (
    singleton,
    direct_vat_code,
    vat_b2b_strategy
)
SELECT
    true,
    (SELECT f.vat_code
     FROM marketplace_seller_fiscal f
     JOIN users u ON u.id = f.seller_id
     WHERE u.seller_inn = '2900000310' AND NOT f.is_agent_sale
     LIMIT 1),
    CASE
        WHEN coalesce((SELECT (config->>'allow_agent_vat_b2b')::boolean FROM elba_settings LIMIT 1), false)
            THEN 'agent_vat_journal'
        ELSE 'sublicense_direct'
    END
ON CONFLICT (singleton) DO NOTHING;

-- 2. Явное согласие автора с сублицензионным приложением к оферте (ст. 1238 ГК РФ)
ALTER TABLE seller_profiles
    ADD COLUMN IF NOT EXISTS sublicense_b2b_accepted_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS sublicense_b2b_accepted_version TEXT;

-- 3. Юридическая модель конкретной позиции заказа (прямая продажа / агент / сублицензия)
-- Previous orders were posted with a commission even for the platform's own products.
-- Keep their original accounting split, including pending orders created before this migration.
ALTER TABLE order_items
    ADD COLUMN sale_legal_model TEXT NOT NULL DEFAULT 'legacy'
        CHECK (sale_legal_model IN ('legacy', 'direct_platform', 'agent', 'sublicense_platform'));

CREATE INDEX IF NOT EXISTS idx_order_items_sale_legal_model
    ON order_items (sale_legal_model, seller_id);
