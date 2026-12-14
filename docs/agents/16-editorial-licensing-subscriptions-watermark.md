# 16. ИИ-редакция, MAX/TG кнопки, Лицензирование Ed25519, Подписки и 4-слойные Водяные знаки

## Инварианты PostgreSQL 19, Moka L1 и HTMX 4

1. **ИИ-редакция и интерактивные кнопки MAX / Telegram (`services/editorial_ai.rs`, `services/messenger_buttons.rs`, `services/author_notifications.rs`)**:
   - Черновики номинаций строятся по материализованной витрине `mv_editorial_module_nominations` (параллельный сбор фактов через `tokio::try_join!`) и сохраняются строго в статусе `draft`.
   - Факт-чекер проверяет каждую ссылку `/module/<slug>` на существование в подтверждённом SQL-пакете.
   - Все callback-кнопки подписаны компактным HMAC-SHA256 токеном `b:<short>` / `c:<short>` (<= 64 байт для Telegram), дедуплицируются в `state.cache.callback_dedupe` (Moka L1, 10 мин) и требуют 2-шагового подтверждения для необратимых действий.
   - Доставка `author_notify_outbox` работает через `PgListener` на канале `messenger_outbox` с пакетным разбором до 16 уведомлений за пробуждение и автоматическим прикреплением inline-кнопок.
   - Админка `/admin/editorial` рендерится Askama-шаблоном (`admin_editorial.html`), обновляется через HTMX 4 (`outerMorph transition:true`) и получает push-события из MAX через WebSocket `/admin/editorial/ws`.

2. **Домены на чекауте и отложенная активация (`routes/cloud_checkout.rs`, `templates/checkout.html`, `static/js/checkout-domains.js`)**:
   - Для защищённых модулей (`protection_type <> 'none'`) сбор основного и тестового домена включается автоматически.
   - При включённой опции `allow_deferred_domains` покупатель может отложить ввод доменов: в `order_items` фиксируются `activation_mode = 'deferred'`, `assigned_slots`, `pending_slots`, а в вебхуке `order.paid` передаётся явный флаг `activation_mode: "deferred"`.
   - При последующей привязке домена в `/account` (`POST /account/licenses/{id}/assign-domain`) генерируется ключ и ставится вебхук `license.domains_assigned`.

3. **Встроенный хаб лицензирования Ed25519 (`services/licensing_hub.rs`, `routes/licensing_hub.rs`)**:
   - Покрывающий Partial Index `idx_license_lookup_active` (`INCLUDE`) обеспечивает Index-Only Scan для `/api/v1/license/verify` и `/activate`.
   - Moka L1 кэш (`license_verify` 5 мин + `license_negative` 45 сек для защиты от brute-force) с мгновенной межпроцессной инвалидацией через `LISTEN license_invalidations`.
   - Эндпоинт `/api/v1/license/check-update` кэшируется в Moka L1 и сверяет право на обновления по подпискам (`updates_support`).
   - Генератор inline-кода + скачиваемый `MiroLicenseGuard.php` (`/seller/modules/{id}/licensing/sdk.php`) для OpenCart 2.3/3.x/4.x.

4. **Подписки авторов (`services/subscriptions.rs`, `routes/subscriptions.rs`)**:
   - Поддерживаются модели `active_license` (SaaS) и `updates_support` (обновления + поддержка).
   - Фоновый биллинг-воркер забирает продления через `FOR UPDATE SKIP LOCKED` по индексу `idx_subs_due_renewal`, выполняет dunning T+1 / T+3 / T+5 в grace-окне, ставит события `subscription.*` в `seller_webhook_deliveries` и поддерживает Pull API `GET /api/v1/seller/subscriptions/{id}`.

5. **4-слойная маркировка ZIP в реальном времени (`services/archive_watermark.rs`, `routes/downloads.rs`)**:
   - При каждом коммерческом скачивании на лету (< 10 мс) встраиваются:
     1) Extra Field `0x4D43` (AES-256-GCM zero-PII),
     2) Lehmer-перестановка Central Directory,
     3) 64-битный Tardos-код в DOS mtime LSB,
     4) EOCD build tag + AST-безопасный XML-маркер в `install.xml` (переживает `unzip && zip -r`).
   - Инспектор утечек (`POST /seller/modules/{id}/watermark-inspect`) поддерживает фолбэк-поиск по расстоянию Хэмминга `tardos_codeword_hex` в PostgreSQL 19 (Index-Only Scan `idx_watermark_issues_tardos_lookup`), если L1 и L4 были срезаны.
