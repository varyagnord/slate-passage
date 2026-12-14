# Кэширование и производительность (Moka L1/L2 + PostgreSQL 19 под 4 ГБ VPS)

## Обязательное правило приёмки задач

**Задача не считается завершённой**, пока не проведена проверка кэширования:
1. Проверить, можно ли безопасно закэшировать новые/изменённые чтения (L1 фрагментный кэш данных или L2 гостевой кэш сжатых HTML/XML ответов в `crates/app/src/services/cache.rs`).
2. Если кэширование применимо и не реализовано — **обязательно реализовать его** с использованием `moka::future::Cache` (`try_get_with` для singleflight, `weigher` по байтам, TTL/TTI).
3. Проверить все точки записи (write-path): после успешного коммита в PostgreSQL вызвать точечный сброс эпохи (`bump_catalog`, `bump_module`, `bump_reviews`, `bump_layout`, `bump_locale`, `bump_content`).
4. Убедиться, что персональные данные авторизованных пользователей (`customer`, `admin`, `Set-Cookie`, `Cache-Control: private/no-store`, ссылки скачивания, кнопки модерации) **никогда** не попадают в общий кэш.
5. Проверить hit/miss статистику и мгновенное обновление после записи (unit-тесты + страница `/admin/health`).

## Трёхуровневая архитектура (бюджет под сервер 4 ГБ RAM)

- **L0 — SQL-гигиена и разделение пулов БД:**
  - HTTP-пул (`DB_POOL_SIZE=24`) и отдельный пул для 19 фоновых воркеров (`DB_WORKER_POOL_SIZE=4`), чтобы фоновые задачи никогда не отбирали соединения у пользователей.
  - Профильные индексы в миграции `20261211000086_cache_and_query_perf.sql` (ускоряют `public_locale_texts`, `modules`, `module_reviews`, `module_timed_discounts`, `module_docs_pages`).
  - Короткое замыкание переводов для `lang = 'ru'` и отказ от вызова `catalog_search_matches` при пустом поисковом запросе.
  - Тюнинг PostgreSQL 19 под 4 ГБ NVMe/SSD VPS: `shared_buffers=512MB`, `effective_cache_size=1536MB`, `work_mem=8MB`, `maintenance_work_mem=128MB`, `random_page_cost=1.1`, `effective_io_concurrency=200`, `max_connections=80`.
- **L1 — Фрагментный кэш данных (`moka`, лимит `CACHE_DATA_BUDGET_MB=32`):**
  - Метаданные локализации страниц `i18n::page` (убирает 1–2 SQL-запроса с каждого GET).
  - Карточки главной и каталога без фильтров, публичная часть карточки модуля `(slug, lang)` отдельно от приватных `buyer`/`downloads`/`can_review`/`can_reply`, отзывы по модулю `(module_id, reviews_epoch)`, `sitemap.xml` и короткий кэш подсказок поиска (45 с).
- **L2 — Гостевой pre-compressed page cache («мини-LSCache», `moka`, лимит `CACHE_PAGE_BUDGET_MB=96`):**
  - Для гостевых `GET`/`HEAD` (без cookie сессий `customer`/`admin`) кэширует готовый уже сжатый (`zstd`/`br`/`gzip`/`identity`) ответ `Bytes` + слабый `ETag` (`304 Not Modified`).
  - Ключ включает `(on_docs, path, normalized_query, lang, hx_request, encoding, scope_epoch)`.
  - Поддерживает **Soft-TTL (Stale-While-Revalidate)**: после 60 с отдаёт ответ мгновенно и тихо обновляет в фоне одним таском до истечения Hard-TTL (300 с).
  - **Фоновый прогрев** (`CACHE_WARMUP=1`) при старте приложения и панель метрик **Hit Rate / RAM / Сброс кэша** на странице `/admin/health`.

## Инварианты корректности кэша (лучшие практики)
- **Снимок эпохи строго ДО запроса в БД:** ключ кэша (с нужными `*_epoch()`) всегда формируется до выполнения SQL-запроса. Если снять эпоху после чтения, параллельная запись может поднять эпоху и старые данные запишутся под новым ключом («отравление эпохи»).
- **Нормализация query по белому списку (`BTreeMap`):** для каждого публичного маршрута L2 разрешены только функциональные параметры (например, `build`, `page`, `q`, `preset`, `php`, `free_only` в каталоге; `build` в карточке модуля; пустой список для `/`, `/authors`, `/blog*`, `/news*`, `/legal/*`). Параметры сортируются через `BTreeMap`, `page=1` и пустые значения схлопываются, а `utm_*`, `erid`, `etext`, `yclid`, `ysclid`, `gclid`, `fbclid`, `rb_clickid`, `ref`, `from` и случайный мусор отбрасываются как из ключа, так и из URI перед рендером на L2 MISS — это защищает `hreflang`/`canonical`/`noindex` от порчи рекламными хвостами, не мешая клиентской JS-атрибуции.
