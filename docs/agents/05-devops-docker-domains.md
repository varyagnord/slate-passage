# 05 — Docker Compose, Домены, Бэкапы и Переносимость

Команды сборки, проверка кеша и передача образа по медленной сети описаны в [инструкции по доставке](../benchmarks/build-and-transfer.md).

## Домены и маршрутизация (Caddy)
1. **Канонический домен:** `https://miropencart.ru`
2. **Кириллический домен:** `миропенкарт.рф` (`xn--80ajijhifihgw.xn--p1ai`) — жёсткий **301 редирект** на `https://miropencart.ru{uri}` (исключает SEO-дубли).
3. **Портал документации модулей:** `https://docs.miropencart.ru` — проксируется на **тот же** Rust/Axum контейнер с сохранением заголовка `Host`, где Axum роутер переключает обработку на `routes/docs_portal.rs`.
4. Caddy выпускает TLS-сертификаты, обслуживает HTTP/1.1, HTTP/2 и HTTP/3 и передаёт `Accept-Encoding` в Axum. Для QUIC выключен 0‑RTT. Для заголовков действует таймаут 10 секунд, для простаивающего соединения — 2 минуты, для подключения к Axum — 3 секунды. Сжатие и выбор представления выполняет Axum.
5. **152-ФЗ РФ:** боевой VPS и PostgreSQL с ПДн граждан РФ размещаются на территории Российской Федерации.

## Docker Compose (продакшен и разработка)
- **`Dockerfile` (multi-stage):**
  1. Node.js устанавливает зависимости из `package-lock.json`, собирает Tailwind CSS, подготавливает локальные файлы HTMX и Alpine.js, версии ассетов по хешу и сжатые копии.
  2. Rustup устанавливает nightly из `rust-toolchain.toml`. Cargo использует все доступные логические ядра, а `rustc` и LLD делят работу с учётом jobserver. Кэш реестра и `target` сохраняет BuildKit. Параметр `RUST_FRONTEND_JOBS` задаёт число потоков разбора и анализа. Шаблоны Askama, SQL-миграции и документы из `docs/legal/` включаются в бинарник.
  3. Runtime-образ `debian:trixie-slim` запускает бинарник от непривилегированного пользователя `appuser` и обслуживает статику из `/app/static`.
  4. Стадия `media-tools` собирает FFmpeg 9.1 и libavif 1.4.2 из исходников с проверкой SHA‑256. FFmpeg включает zlib для входных PNG и Opus для браузерной записи. `avifenc` и `avifdec` копируются в runtime вместе с `ffmpeg` и `ffprobe`.
- **`docker-compose.yml` (prod):**
  - `app` — бинарник `miropencart`, `depends_on: db (service_healthy)`, `.env`, volume `./storage:/app/storage`.
  - `db` — `postgres:19-bookworm`, volume `pg_data:/var/lib/postgresql`, `healthcheck` (`pg_isready`), `io_method=worker`, `scram-sha-256`, `restart: unless-stopped`.
  - `caddy` — reverse-proxy версии 2.11.9, закреплённый по digest. При первом запуске ждёт ответа `/readyz` приложения. Эндпоинт проверяет подключение к PostgreSQL с таймаутом 2 секунды.
  - `media-assets` — первичное предсжатие `storage/public` и обновление сжатых копий при изменениях в этом каталоге.
- **`docker-compose.dev.yml` (dev):**
  - Поднимает локальный PostgreSQL 19 на `127.0.0.1:5432`. Приложение запускается нативно и слушает `127.0.0.1:8080`. Адреса для ссылок и проверки `Origin` задаются переменными `PRIMARY_ORIGIN` и `DOCS_ORIGIN`. Порядок запуска и задания пароля описан в [README.md](../../README.md#локальный-запуск).

## Раздача и сжатие

- Публичные динамические ответы от 512 байт сжимаются на уровне 1 через `zstd`, `br` или `gzip` в зависимости от `Accept-Encoding`. Аккаунты, админка, оплата, переписка и поток чата исключены из динамического сжатия.
- `npm run build` создаёт `.br` (11), `.zst` (19) и `.gz` (9). Axum раздаёт их с исходным MIME-типом и `Vary: Accept-Encoding`. Для уже сжатых форматов, файлов короче 256 байт и копий с экономией менее 5% или 32 байт хранится исходный файл.
- Ресурсы `/static/v/<хеш>/…` получают `public, max-age=31536000, immutable` после успешной выдачи. Прежние адреса `/static/…` поддерживают условные запросы. Каталог проверяет актуальность при повторном заходе, а сессии, админка и оплата используют `private, no-store`.
- Onest и JetBrains Mono обслуживаются с домена сайта. Файлы латинских и кириллических наборов находятся рядом с лицензиями SIL OFL в `crates/templates/static/fonts`.
- Под `/media/` монтируется `MEDIA_DIR` (локально `storage/public`, в контейнере `/app/storage/public`). При загрузке публикуйте новый оригинал атомарным переименованием. Фоновый процесс пересжимает файл после изменения. До появления актуальной копии Axum отдаёт оригинал. Для разовой обработки доступна команда `npm run assets:precompress -- storage/public`.
- Методика и результаты доступны в [бенчмарке сжатия](../benchmarks/compression.md) и [аудите витрины](../benchmarks/storefront.md).

## Бэкапы и правило переносимости
- Скрипт `scripts/backup-pg-s3.sh` делает `pg_dump -Fc` и синхронизирует `storage/` в S3-совместимое хранилище (Selectel / Yandex Object Storage / Timeweb S3).
- **Критерий переносимости:** полный переезд на новый VPS = 3 команды: `git pull` + `.env` → `docker compose up -d` → `pg_restore`.
- Запрещён любой vendor-lock; все секреты строго в `.env` (в репозитории только `.env.example`).
