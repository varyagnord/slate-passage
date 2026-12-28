SET LOCAL lock_timeout='4s';
-- v62: Branded section icon keys, full Catalog Mega-Menu visibility,
-- dedicated Themes / Templates section, listing_kind & author template specs (PG19).

-- 1. Icon key per catalog category for the CSP-safe SVG sprite (sections-sprite.svg).
ALTER TABLE categories
    ADD COLUMN IF NOT EXISTS icon_key text NOT NULL DEFAULT 'all';

UPDATE categories SET icon_key = v.icon_key
FROM (VALUES
    ('auth-security', 'auth'),
    ('speed-cache', 'speed'),
    ('payments-54fz', 'payments'),
    ('seo-marketing', 'seo'),
    ('notifications', 'notify'),
    ('catalog-operations', 'catalog'),
    ('customer-support', 'support'),
    ('themes', 'themes')
) AS v(slug, icon_key)
WHERE categories.slug = v.slug;

-- 2. Reveal existing speed-cache and notifications categories in the Catalog Mega-Menu
--    and make sure every menu section has a crisp 1-line description.
UPDATE categories
SET show_in_menu = true,
    description = CASE
        WHEN slug = 'speed-cache' AND description = '' THEN
            'Полностраничный кэш, оптимизация LCP, WebP/AVIF и ускорение витрины.'
        WHEN slug = 'notifications' AND description = '' THEN
            'Telegram, MAX, email-оповещения о заказах, остатках и событиях магазина.'
        ELSE description
    END
WHERE published AND slug IN ('speed-cache', 'notifications');

-- 3. Dedicated "Шаблоны и темы" (/catalog/themes) section for theme authors.
INSERT INTO categories (id, slug, name_ru, description, translations, sort_order, published, show_in_menu, icon_key)
VALUES (
    '019af000-0000-7000-8000-000000000009',
    'themes',
    'Шаблоны и темы',
    'Адаптивные темы OpenCart и ocStore с живым демо, PageSpeed и готовыми адаптациями.',
    '{"en":"Themes & Templates","de":"Themes & Vorlagen","es":"Plantillas y temas","fr":"Thèmes et modèles","uk":"Шаблони та теми","kk":"Үлгілер мен тақырыптар","be":"Шаблоны і тэмы","uz":"Shablonlar va mavzular","az":"Şablonlar və mövzular","hy":"Կաղապարներ և թեմաներ","ka":"შაბლონები და თემები"}'::jsonb,
    2,
    true,
    true,
    'themes'
)
ON CONFLICT (slug) DO NOTHING;

ALTER TABLE modules
    ADD COLUMN IF NOT EXISTS listing_kind text NOT NULL DEFAULT 'module',
    ADD COLUMN IF NOT EXISTS demo_storefront_url text,
    ADD COLUMN IF NOT EXISTS demo_admin_url text,
    ADD COLUMN IF NOT EXISTS pagespeed_mobile smallint,
    ADD COLUMN IF NOT EXISTS pagespeed_desktop smallint;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'modules_listing_kind_check') THEN
        ALTER TABLE modules
            ADD CONSTRAINT modules_listing_kind_check
            CHECK (listing_kind IN ('module', 'theme', 'bundle'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'modules_demo_storefront_https') THEN
        ALTER TABLE modules
            ADD CONSTRAINT modules_demo_storefront_https
            CHECK (demo_storefront_url IS NULL OR demo_storefront_url ~ '^https://[^/@]+/');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'modules_demo_admin_https') THEN
        ALTER TABLE modules
            ADD CONSTRAINT modules_demo_admin_https
            CHECK (demo_admin_url IS NULL OR demo_admin_url ~ '^https://[^/@]+/');
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'modules_pagespeed_bounds') THEN
        ALTER TABLE modules
            ADD CONSTRAINT modules_pagespeed_bounds
            CHECK (
                (pagespeed_mobile IS NULL OR pagespeed_mobile BETWEEN 0 AND 100)
                AND (pagespeed_desktop IS NULL OR pagespeed_desktop BETWEEN 0 AND 100)
            );
    END IF;
END $$;
