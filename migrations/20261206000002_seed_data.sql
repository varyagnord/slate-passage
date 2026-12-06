-- ============================================================================
-- Мир OpenCart — Миграция 002: Тестовые данные и реквизиты ООО «АЛЬФА - ИТ»
-- ============================================================================

-- Настройки площадки и реквизиты ИНН 2900000310
INSERT INTO site_settings (key, value) VALUES
('organization', '{
  "name": "ООО «АЛЬФА - ИТ»",
  "full_name": "Общество с ограниченной ответственностью «АЛЬФА - ИНФОРМТЕХНОЛОГИИ»",
  "inn": "2900000310",
  "kpp": "290001001",
  "ogrn": "1232900006239",
  "address": "166000, Ненецкий автономный округ, г. Нарьян-Мар, ул. Октябрьская, д. 11, кв. 6",
  "director": "Левчаткин Валентин Александрович",
  "domains": ["miropencart.ru", "миропенкарт.рф", "docs.miropencart.ru"],
  "related_projects": ["opencarter.ru", "easytokens.ru", "easychat24.ru"]
}'::jsonb),
('marketplace', '{
  "seller_registration_mode": "manual_approval",
  "platform_fee_percent": 15,
  "hold_days": 14,
  "referral_reward_percent": 5,
  "active_payment_providers": ["cloudpayments", "yookassa"],
  "supported_languages": ["ru","en","de","es","fr","uk","kk","be","uz","az","hy","ka"]
}'::jsonb),
('ai_config', '{
  "enabled": true,
  "chat_bots_enabled": true,
  "forum_bots_enabled": true,
  "auto_translate_blog": true,
  "auto_translate_dm": true,
  "auto_translate_chat": true,
  "chat_interval_minutes_min": 25,
  "chat_interval_minutes_max": 90
}'::jsonb)
ON CONFLICT (key) DO NOTHING;

-- Роли и права
INSERT INTO roles (code, title, description) VALUES
('superadmin', 'Владелец площадки', 'Полный доступ ко всем настройкам, финансам и ролям'),
('admin', 'Администратор', 'Управление каталогом, пользователями, контентом и настройками'),
('moderator', 'Модератор', 'Проверка модулей, модерация форума, чата и отзывов'),
('support', 'Поддержка', 'Обработка обращений в администрацию и споров'),
('accountant', 'Финансист', 'Просмотр ledger, чеков 54-ФЗ и заявок на выплаты'),
('seller', 'Продавец', 'Публикация модулей, документации и ответы покупателям'),
('buyer', 'Покупатель', 'Покупки, лицензии, отзывы, рефералка и общение')
ON CONFLICT (code) DO NOTHING;

INSERT INTO permissions (code, description) VALUES
('modules.moderate', 'Одобрение и отклонение модулей продавцов'),
('sellers.approve', 'Одобрение заявок на статус продавца'),
('finance.view', 'Просмотр балансов, комиссий 15% и чеков'),
('finance.payouts', 'Проведение выплат продавцам'),
('community.moderate', 'Модерация чата, форума и отзывов'),
('legal.manage', 'Редактирование оферты, политики ПДн и просмотр журнала согласий'),
('ai.manage', 'Настройка OpenAI-эндпоинта, промптов и ботов')
ON CONFLICT (code) DO NOTHING;

-- Справочник сборок OpenCart / ocStore
INSERT INTO cms_builds (code, label, family, sort_order) VALUES
('oc41', 'OpenCart 4.1.x', 'opencart', 1),
('oc40', 'OpenCart 4.0.x', 'opencart', 2),
('oc30', 'OpenCart 3.0.x', 'opencart', 3),
('ocstore30', 'ocStore 3.0.x', 'ocstore', 4),
('oc23', 'OpenCart 2.3', 'opencart', 5),
('ocstore23', 'ocStore 2.3', 'ocstore', 6),
('ocpro23', 'OpenCart.PRO 2.3', 'opencart_pro', 7)
ON CONFLICT (code) DO NOTHING;

-- Категории каталога
INSERT INTO categories (id, slug, name_ru, translations, sort_order) VALUES
('019af000-0000-7000-8000-000000000001', 'auth-security', 'Авторизация и безопасность', '{"en":"Auth & Security","de":"Auth & Sicherheit","kk":"Авторизация","uk":"Авторизація"}'::jsonb, 1),
('019af000-0000-7000-8000-000000000002', 'speed-cache', 'Скорость, кэш и WebP/AVIF', '{"en":"Speed, Cache & AVIF","de":"Speed & Cache","kk":"Жылдамдық пен кэш","uk":"Швидкість та кеш"}'::jsonb, 2),
('019af000-0000-7000-8000-000000000003', 'payments-54fz', 'Оплата и 54-ФЗ', '{"en":"Payments & Billing","de":"Zahlungen","kk":"Төлемдер","uk":"Оплата"}'::jsonb, 3),
('019af000-0000-7000-8000-000000000004', 'seo-marketing', 'SEO и маркетинг', '{"en":"SEO & Marketing","de":"SEO & Marketing","kk":"SEO және маркетинг","uk":"SEO та маркетинг"}'::jsonb, 4)
ON CONFLICT (slug) DO NOTHING;

-- Пользователи: владелец площадки (ООО «АЛЬФА - ИТ»), продавцы, покупатель и ИИ-боты
INSERT INTO users (id, username, email, display_name, bio, role_code, preferred_lang, ref_code, is_seller, seller_status, seller_legal_type, seller_legal_name, seller_inn, seller_phone, is_ai_bot) VALUES
('019af100-0000-7000-8000-000000000001', 'alfa_it', 'admin@miropencart.ru', 'ООО «АЛЬФА - ИТ» (OpenCarter)', 'Официальная команда разработки Мир OpenCart и OpenCarter.ru. Высоконагруженные модули для OpenCart и ocStore.', 'superadmin', 'ru', 'ALFAIT', true, 'approved', 'ooo', 'ООО «АЛЬФА - ИТ»', '2900000310', '+79000000310', false),
('019af100-0000-7000-8000-000000000002', 'dev_kuznetsov', 'alexey@ocdev.ru', 'Алексей Кузнецов', 'Специалист по оптимизации скорости, кэшированию и WebP/AVIF для OpenCart 3–4.', 'seller', 'ru', 'KUZNETSOV', true, 'approved', 'ip', 'ИП Кузнецов Алексей Сергеевич', '770123456789', '+79161112233', false),
('019af100-0000-7000-8000-000000000003', 'elena_store', 'elena@shop-demo.ru', 'Елена Морозова', 'Владелец интернет-магазина на ocStore 3.0', 'buyer', 'ru', 'ELENA26', false, 'none', NULL, NULL, NULL, NULL, false),
('019af100-0000-7000-8000-000000000004', 'bot_dmitry_oc', NULL, 'Дмитрий (ocStore)', 'ИИ-участник сообщества по вопросам кэша и PHP 8.3', 'buyer', 'ru', 'BOTDMITRY', false, 'none', NULL, NULL, NULL, NULL, true),
('019af100-0000-7000-8000-000000000005', 'bot_marcus_de', NULL, 'Marcus (OpenCart EU)', 'ИИ-участник сообщества по OpenCart 4.x', 'buyer', 'en', 'BOTMARCUS', false, 'none', NULL, NULL, NULL, NULL, true)
ON CONFLICT (username) DO NOTHING;

-- Тестовые модули каталога
INSERT INTO modules (id, seller_id, category_id, slug, title, short_summary, description_html, is_free, price_kopecks, compatible_builds, compatible_php, protection_type, download_source, current_version, is_featured, status, rating_avg, reviews_count, sales_count) VALUES
(
  '019af200-0000-7000-8000-000000000001',
  '019af100-0000-7000-8000-000000000001',
  '019af000-0000-7000-8000-000000000001',
  'strizh-passkeys-oauth',
  'Стриж Pro — Passkeys, Яндекс ID и VK ID для OpenCart',
  'Мгновенная авторизация покупателей без паролей по биометрии (WebAuthn/Passkeys), через Яндекс ID и VK ID с сохранением корзины.',
  '<p>Модуль <strong>Стриж Pro</strong> переводит авторизацию вашего магазина OpenCart / ocStore на современный стандарт WebAuthn Passkeys (Face ID, Touch ID, Windows Hello) плюс вход в один клик через Яндекс ID и VK ID.</p><ul><li>Полная совместимость с PHP 8.1–8.4 и OpenCart 3.0 / 4.x</li><li>Не ломает стандартную регистрацию и сохраняет гостевую корзину</li><li>Чистый код без ionCube, документация на docs.miropencart.ru</li></ul>',
  false, 290000,
  ARRAY['oc41','oc40','oc30','ocstore30'], ARRAY['8.1','8.2','8.3','8.4'],
  'license_key', 'local_archive', '3.4.0', true, 'published', 4.95, 24, 186
),
(
  '019af200-0000-7000-8000-000000000002',
  '019af100-0000-7000-8000-000000000002',
  '019af000-0000-7000-8000-000000000002',
  'turbocache-avif-pro',
  'ТурбоКэш Pro + Автоконвертация WebP и AVIF',
  'Полностраничный кэш с прогревом, автоматической генерацией AVIF/WebP и стабильным PageSpeed 95+ даже на каталоге 100 000 товаров.',
  '<p>Ускоряет TTFB OpenCart до 30–60 мс за счёт умного страничного кэша с точечной инвалидацией при изменении остатков и цен.</p>',
  false, 349000,
  ARRAY['oc40','oc30','ocstore30','ocstore23'], ARRAY['7.4','8.0','8.1','8.2','8.3'],
  'domain_bound', 'local_archive', '2.8.1', true, 'published', 4.88, 19, 142
),
(
  '019af200-0000-7000-8000-000000000003',
  '019af100-0000-7000-8000-000000000001',
  '019af000-0000-7000-8000-000000000003',
  'cloudpayments-yookassa-54fz',
  'CloudPayments + ЮKassa 54-ФЗ Агент Про',
  'Два платёжных шлюза в одном модуле с агентскими тегами 1222/1224/1226, возвратами, холдированием и авточеками.',
  '<p>Готовое решение для приёма карт, СБП, SberPay и Яндекс Пэй с полной поддержкой ФФД 1.2 и агентской схемы.</p>',
  false, 240000,
  ARRAY['oc41','oc40','oc30','ocstore30','oc23'], ARRAY['7.4','8.1','8.2','8.3','8.4'],
  'none', 'local_archive', '4.1.0', true, 'published', 4.92, 15, 118
),
(
  '019af200-0000-7000-8000-000000000004',
  '019af100-0000-7000-8000-000000000001',
  '019af000-0000-7000-8000-000000000004',
  'lastochka-notify-free',
  'Ласточка — Уведомления о заказах в Telegram и VK',
  'Бесплатный лёгкий модуль мгновенных уведомлений менеджерам о новых заказах, отзывах и вопросах покупателей.',
  '<p>Открытый исходный код, установка через стандартный установщик расширений за 1 минуту.</p>',
  true, 0,
  ARRAY['oc41','oc40','oc30','ocstore30','ocstore23'], ARRAY['7.4','8.0','8.1','8.2','8.3','8.4'],
  'none', 'local_archive', '1.9.2', false, 'published', 4.97, 41, 620
)
ON CONFLICT (slug) DO NOTHING;

-- Скидки от количества лицензий
INSERT INTO module_volume_discounts (module_id, min_qty, discount_percent) VALUES
('019af200-0000-7000-8000-000000000001', 3, 15),
('019af200-0000-7000-8000-000000000001', 5, 25),
('019af200-0000-7000-8000-000000000002', 3, 12),
('019af200-0000-7000-8000-000000000003', 3, 10)
ON CONFLICT (module_id, min_qty) DO NOTHING;

-- Документация для поддомена docs.miropencart.ru
INSERT INTO module_docs_pages (module_id, slug, title, content_html, sort_order) VALUES
('019af200-0000-7000-8000-000000000001', 'getting-started', 'Установка и первый запуск', '<h2>Требования</h2><p>OpenCart 3.0+ или 4.x, PHP 8.1+, активный HTTPS (обязательно для WebAuthn Passkeys).</p><h2>Установка</h2><pre><code>1. Загрузите strizh-pro.ocmod.zip через Расширения → Установка расширений\n2. Обновите кэш модификаторов\n3. Включите модуль в Расширения → Модули → Стриж Pro</code></pre>', 1),
('019af200-0000-7000-8000-000000000001', 'oauth-setup', 'Настройка Яндекс ID и VK ID', '<h2>Подключение Яндекс ID</h2><p>Создайте приложение в oauth.yandex.ru и укажите Callback URL <code>https://ваш-домен.ru/index.php?route=extension/strizh/callback/yandex</code>.</p>', 2),
('019af200-0000-7000-8000-000000000002', 'avif-setup', 'Настройка генерации AVIF и WebP', '<h2>Требования к серверу</h2><p>Убедитесь, что на сервере установлена библиотека <code>GD</code> с поддержкой AVIF либо <code>Imagick 7+</code>.</p>', 1)
ON CONFLICT (module_id, slug) DO NOTHING;

-- Отзывы с ответами продавца
INSERT INTO module_reviews (module_id, author_id, rating, body, is_verified_buyer, seller_reply, seller_replied_at) VALUES
('019af200-0000-7000-8000-000000000001', '019af100-0000-7000-8000-000000000003', 5, 'Поставили на ocStore 3.0.3.7 + PHP 8.2. Покупатели реально стали чаще заходить через Яндекс ID и Face ID, конверсия оформления выросла заметно. Документация на docs.miropencart.ru очень понятная.', true, 'Елена, спасибо за подробный отзыв! В ближайшем обновлении 3.5 добавим также быстрый вход в один клик прямо из мини-корзины.', now() - interval '2 days')
ON CONFLICT (module_id, author_id) DO NOTHING;

-- Стартовые разделы форума на Rust
INSERT INTO forum_categories (id, slug, title, description, sort_order) VALUES
('019af300-0000-7000-8000-000000000001', 'opencart-4', 'OpenCart 4.x — переход и разработка', 'События, архитектура расширений, совместимость с PHP 8.3/8.4', 1),
('019af300-0000-7000-8000-000000000002', 'ocstore-3', 'OpenCart 3.x / ocStore 3', 'Настройка, модификаторы OCMOD, шаблоны и стабильная работа', 2),
('019af300-0000-7000-8000-000000000003', 'speed-seo', 'Скорость, кэш, AVIF и SEO', 'Ускорение TTFB, микроразметка, Core Web Vitals и индексация', 3),
('019af300-0000-7000-8000-000000000004', 'payments-law', 'Оплата, 54-ФЗ, ЮKassa и CloudPayments', 'Агентские чеки, СБП, настройка касс и юридические вопросы', 4)
ON CONFLICT (slug) DO NOTHING;

-- Чат на главной + переводы (демо мультиязычности)
INSERT INTO homepage_chat_messages (id, user_id, source_lang, body) VALUES
('019af400-0000-7000-8000-000000000001', '019af100-0000-7000-8000-000000000004', 'ru', 'Подскажите, кто переводил ocStore 3.0 на PHP 8.2 — какие модули кэша стабильнее держат 50к товаров?'),
('019af400-0000-7000-8000-000000000002', '019af100-0000-7000-8000-000000000005', 'en', 'Has anyone tested Passkeys login on OpenCart 4.1 with custom checkout themes?')
ON CONFLICT (id) DO NOTHING;

INSERT INTO homepage_chat_translations (message_id, lang, translated_body) VALUES
('019af400-0000-7000-8000-000000000001', 'en', 'Quick question: for those who migrated ocStore 3.0 to PHP 8.2, which cache module handles 50k products most reliably?'),
('019af400-0000-7000-8000-000000000002', 'ru', 'Кто-нибудь тестировал вход по Passkeys на OpenCart 4.1 с кастомными темами оформления заказа?')
ON CONFLICT (message_id, lang) DO NOTHING;

-- ИИ-персоны для чата и форума
INSERT INTO ai_bot_personas (user_id, persona_prompt, focus_topics) VALUES
('019af100-0000-7000-8000-000000000004', 'Ты практичный владелец магазина на ocStore 3.0. Задавай короткие (1-2 предложения), продуманные и естественные вопросы про скорость, кэш, SEO и модули OpenCart.', ARRAY['ocstore3','cache','php8','seo']),
('019af100-0000-7000-8000-000000000005', 'You are a concise European OpenCart 4 developer. Ask short, thoughtful technical questions about OpenCart 4.x extensions, Passkeys, and performance.', ARRAY['opencart4','passkeys','performance'])
ON CONFLICT (user_id) DO NOTHING;

-- Блог + мультиязычные переводы
INSERT INTO blog_posts (id, author_id, slug, source_lang) VALUES
('019af500-0000-7000-8000-000000000001', '019af100-0000-7000-8000-000000000001', 'opencart-4-php83-checklist', 'ru')
ON CONFLICT (slug) DO NOTHING;

INSERT INTO blog_post_translations (post_id, lang, title, excerpt, content_html, is_ai_translated) VALUES
('019af500-0000-7000-8000-000000000001', 'ru', 'Чек-лист перехода OpenCart на PHP 8.3 и формат AVIF в 2026 году', 'Как ускорить витрину в 2 раза, не потеряв совместимость со старыми модификаторами OCMOD.', '<p>Переход на PHP 8.3 и отдачу изображений в формате AVIF даёт самый быстрый прирост Core Web Vitals для магазинов на OpenCart и ocStore.</p>', false),
('019af500-0000-7000-8000-000000000001', 'en', 'OpenCart PHP 8.3 & AVIF Migration Checklist for 2026', 'How to double storefront speed without breaking legacy OCMOD extensions.', '<p>Upgrading to PHP 8.3 and serving AVIF assets delivers the fastest Core Web Vitals boost for OpenCart and ocStore storefronts.</p>', true),
('019af500-0000-7000-8000-000000000001', 'de', 'Checkliste für OpenCart auf PHP 8.3 und AVIF im Jahr 2026', 'So verdoppeln Sie die Shop-Geschwindigkeit ohne OCMOD-Konflikte.', '<p>Das Upgrade auf PHP 8.3 und AVIF-Bilder bringt den schnellsten Core-Web-Vitals-Gewinn für OpenCart-Shops.</p>', true),
('019af500-0000-7000-8000-000000000001', 'kk', '2026 жылы OpenCart-ты PHP 8.3 және AVIF форматына көшіру чек-листі', 'Ескі OCMOD модульдерін бұзбай дүкен жылдамдығын 2 есе арттыру жолдары.', '<p>PHP 8.3 нұсқасына өту және AVIF суреттерін қолдану OpenCart дүкендерінің жылдамдығын айтарлықтай арттырады.</p>', true)
ON CONFLICT (post_id, lang) DO NOTHING;
