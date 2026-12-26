# 19. Пакет зрелости площадки v40 (B2B, промокоды, бандлы, SLA-тикеты, релизы, Ops и аудит)

## Назначение
Патч v40 закрывает 6 эксплуатационных и коммерческих контуров для **клиента**, **автора** и **администратора** без дублирования существующих таблиц и модулей.

## Модули и маршруты

1. **B2B-счета для ООО и ИП (`b2b_invoices`)**
   - Клиент: `/account/b2b-invoices`, печатная форма `/account/b2b-invoices/{id}/print`, PDF-копия `/account/b2b-invoices/{id}/pdf` (проверка контрольной суммы ИНН 10/12 цифр).
   - В /admin/b2b для сопоставления нужны номер счёта MOC-YYYY-NNNN, ИНН, точная сумма, банк и номер операции. Совпадения только по ИНН и сумме недостаточно. Пустое или неоднозначное назначение требует ручной сверки.

2. **Партнёрка для веб-студий, промокоды и комплекты**
   - Автор / студия: `/seller/partner` (`studio_partner_profiles`, `studio_partner_ledger`), `/seller/promos` (расширяет существующую `module_promo_codes`).
   - Витрина: `/bundles` (`module_bundles`, `module_bundle_items`), проверка промокода `POST /api/v1/promos/quote` (целочисленные расчёты в копейках).
   - Админ: `/admin/promos`, `POST /admin/bundles` (`platform_promo_codes`, `platform_promo_redemptions`).

3. **Тикеты поддержки по заказам с SLA 48 ч (`order_support_tickets`)**
   - Вынесены в отдельную таблицу, чтобы не ломать существующую контактную `support_tickets`.
   - Привязка к `orders` и `customer_stores` (передаёт `cms_family / cms_version / php_version`).
   - Клиент: `/account/tickets`; Автор: `/seller/tickets` (функция PG `seller_avg_response_minutes()` считает медиану первого ответа за 180 дней); Админ: `/admin/tickets` + внутренние заметки (`is_internal`).
   - Автоэскалация просроченных тикетов выполняется фоновым воркером `services::ops::worker`.

4. **Пульт надёжности (`/admin/ops`), публичный `/status` и Read-Only режим**
   - Существующий `/admin/health` не ломается; добавлен операционный пульт `/admin/ops` + Axum SSE `/admin/ops/stream` (`LISTEN/NOTIFY` канал `miro_ops_live`).
   - Флаг `read_only_maintenance_enabled` кешируется в `Moka`/`AtomicBool` (`services::ops::maintenance_guard`): разрешает чтение, скачивания, `/admin/*`, `/auth/*`, `/unsubscribe/*`, `/webhooks/*`, `/status`, блокируя остальные записи ответом `503`.
   - Дедупликация алертов в `ops_alert_state` (окно 6 ч).

5. **Умный контроль релизов и адресные уведомления покупателям**
   - Расширяет `module_releases` полями `release_kind`, `changelog_md`, `php_compat`, `ocmod_check_status`, `ocmod_check_report`.
   - Скрипт `scripts/release-check-ocmod.py` (без распаковки на диск, DTD/XXE отключены) проверяет `install.xml` / `*.ocmod.xml`, опасные вызовы PHP и совместимость с PHP 7.4–8.3.
   - Автор: `/seller/releases` (массовая отправка уведомлений покупателям модуля одним SQL `INSERT ... SELECT DISTINCT`).
   - Клиент: `/account/updates` и JSON-лента коннектора `/api/v1/connector/updates`.

6. **Единый журнал аудита (`/admin/audit`) и проверка бэкапов**
   - Неизменяемый журнал `staff_audit_events`, фильтр по разделу, экспорт CSV с нейтрализацией формул (`ops::csv_safe`).
   - Скрипт `scripts/backup-restore-check.sh` еженедельно разворачивает последний дамп во временную БД, пишет метрики в `ops_backup_restore_checks` и отправляет отчёт владельцу в Telegram.

## Инварианты безопасности и 152-ФЗ
- Все SQL-запросы параметризованы; `SET LOCAL lock_timeout = '5s'` в миграции `189`.
- Все изменяющие действия админки требуют `require_same_origin` + `admin.fresh` и пишутся в `staff_audit_events`.
- Триггер `trg_clear_anonymized_v40` очищает контактные e-mail в счетах, закрывает открытые тикеты и ставит партнёрский профиль на паузу при обезличивании пользователя.
