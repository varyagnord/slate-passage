# Закрытие интеграционных разрывов и аудит качества (v41)

Документ фиксирует исправления и достройки, внесённые поверх Пакета зрелости v40.

## Что достроено
- **B2B и бухгалтерия:**
  - `GET /api/v1/b2b/inn-lookup` — подсказки DaData (`DADATA_API_KEY`, строгий HTTPS).
  - `POST /api/internal/b2b-match` — межсерверная автосверка выписки (`B2B_STATEMENT_TOKEN`, SHA-256 constant-time сравнение), хелпер `notify_b2b_match()` в `scripts/sber_statements.py`.
  - Пост-коммитный вызов `auto_match_bank_payment` в `payout_statement_sync.rs` (без вложенного давления на пул БД).
  - Формальные реквизиты поставщика (`B2B_SUPPLIER_*`) на печатной форме счёта и транслитерация кириллицы в PDF.
  - Привязка опционального `order_id` при создании счёта с проверкой принадлежности покупателю.
  - `POST /admin/b2b/{id}/upd` — управление статусом УПД (`pending`, `sent_diadoc`, `signed`, `not_needed`) из `/admin/b2b`.
- **Партнёрка, промокоды и комплекты:**
  - Начисление партнёрского вознаграждения (`accrue_partner_reward_tx`) при ручной и автоматической оплате B2B-счёта.
  - `POST /admin/bundles/{id}/items` и `POST /admin/bundles/{id}/items/{module_id}/remove` — управление составом комплектов в `/admin/promos` с инвалидацией `catalog_epoch`.
  - Реальный расчёт суммы корзины (`parseTotalKopecks()`) в JS-форме промокода в `basket.html`.
- **Поддержка и коммуникации:**
  - `mail::send_plain_notice` с проверкой относительного пути (`/…`, без `//` и CRLF).
  - Почтовое уведомление контрагенту (`notify_ticket_counterparty`) при ответах в тикетах (пропускается для внутренних заметок админа).
  - Время ответа автора (`seller_avg_response_minutes`) на карточке модуля с кэшированием Moka по `ops_epoch`.
- **Надёжность, релизы и документация:**
  - Реальная отправка Telegram-алертов владельцу в `ops::worker` (`OPS_ALERT_TG_BOT_TOKEN`, `OPS_ALERT_TG_CHAT_ID`) только при дедуплицированном срабатывании.
  - Очередь email-уведомлений покупателям о новых релизах (`FOR UPDATE SKIP LOCKED` в `ops::worker`).
  - `release_scanner.rs` заполняет `ocmod_check_status` и `php_compat` в обоих ветках `UPDATE module_releases`.
  - Ссылка из `/admin/health` на `/admin/ops`, убран голый `.unwrap()` в тесте `newsletter.rs`, синхронизированы `BACKLOG.md` и `AGENTS.md`.

## Переменные окружения
См. блок «Closure Audit v41» в `.env.example`.

## Проверка на сервере
Контейнер сборки не содержит Rust/Cargo и PostgreSQL 19. Перед релизом выполните:
1. `cargo test --workspace`
2. Миграции `sqlx migrate run` и прогон `scripts/tests/release-gate-v41.py` (вместе с `v33`–`v40`).
