# Производительность, PostgreSQL 19, графы, Rust 2024 и HTMX 4 (v42)

Документ описывает оптимизации и исправления поверх Пакета v41.

## PostgreSQL 19 (миграция `20261225000190_perf_pg19_indexes_and_graphs_v42.sql`)
- `idx_release_alerts_email_outbox` — частичный покрывающий индекс (`INCLUDE`) для очереди `FOR UPDATE OF a SKIP LOCKED` в `ops::dispatch_pending_release_emails`.
- `idx_nl_deliveries_failed_7d`, `idx_npd_agent_fee_stuck`, `idx_b2b_invoices_issued_created` — узкие частичные индексы для `ops::collect_health_snapshot`.
- `idx_bundle_items_module_rev` — обратный покрывающий индекс для поиска комплектов по модулю.
- `idx_module_releases_php_compat_gin` — GIN-индекс массива `php_compat` для фильтрации `@>`.
- `idx_staff_audit_created_brin` — компактный BRIN-индекс (`pages_per_range = 64`) для неизменяемого журнала аудита.
- `idx_b2b_invoices_search_trgm`, `idx_order_tickets_search_trgm` — `pg_trgm` GIN-индексы для живого HTMX 4 поиска в админке.
- `idx_order_tickets_admin_queue` — очередь эскалированных тикетов по SLA.
- `bundle_graph_for_module(p_module_id, p_limit)` — цикл-безопасный 2-хоп граф (`WITH RECURSIVE`) смежных комплектов и расчёта экономии.

## Rust 2024, Tokio и Moka L1
- Исправлен вызов `state.cache.get_or_load` в `catalog.rs` (обязательный `Result<Arc<T>, AppError>` для кэширования `seller_avg_response_minutes`).
- Убран N+1 в `load_bundles_view()` (до 24 запросов заменены на 1 `ANY($1::uuid[])` + `HashMap`).
- Добавлен Moka L1 кэш `load_bundles_view_cached()` (по `catalog_epoch`, инвалидируется при создании комплекта и изменении состава).
- `ops::collect_health_snapshot()` объединён в 1 SQL round-trip вместо 4 одновременных соединений; добавлен `get_health_snapshot_cached()` (15-секундное окно + мгновенный сброс по `ops_epoch`).
- `tokio::join!` / `tokio::try_join!` в `admin_ops` и `admin_promos`.
- Общие пулы `std::sync::LazyLock<Option<reqwest::Client>>` (HTTP/2 keep-alive, `redirect::Policy::none()`) для DaData и Telegram-алертов.
- ASCII fast-path в `commerce_plus::translit_ru()` и предварительное выделение буфера в `admin_audit_csv()`.

## HTMX 4 и полировка интерфейсов
- `ops-desk.js`: пауза/возобновление SSE по `visibilitychange` (экономия слотов VPS), debounced `outerMorph`.
- Живой поиск без перезагрузки (`hx-trigger="input changed delay:220ms, search"`, `hx-sync="this:replace"`, `hx-push-url="true"`) в `/admin/b2b` и `/admin/tickets`.
- Instant `outerMorph`-действия в `/admin/ops` (Read-Only), `/admin/audit` (фильтр разделов), `/admin/b2b` (УПД/оплата), `/admin/promos` (состав комплектов), `/status` (обновление) и `/account/updates` (прочитано).
- Единые русские статусы, `tabular-nums`, отказ от визуального шума и лишних капсул в метаданных, `hx-preload="mousedown"` на навигационных ссылках.

## Проверка на сервере
Контейнер не содержит Cargo/Rust и PostgreSQL 19 — на целевом сервере выполните `cargo test --workspace`, `sqlx migrate run` и прогон `EXPLAIN (ANALYZE, BUFFERS)` по новым индексам и `bundle_graph_for_module`.
