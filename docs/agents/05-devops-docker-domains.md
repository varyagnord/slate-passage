# 05 — Docker Compose, Домены, Бэкапы и Переносимость

## Домены и маршрутизация (Caddy)
1. **Канонический домен:** `https://miropencart.ru`
2. **Кириллический домен:** `миропенкарт.рф` (`xn--80ajkcbqcfk1c.xn--p1ai`) — жёсткий **301 редирект** на `https://miropencart.ru{uri}` (исключает SEO-дубли).
3. **Портал документации модулей:** `https://docs.miropencart.ru` — проксируется на **тот же** Rust/Axum контейнер с сохранением заголовка `Host`, где Axum роутер переключает обработку на `routes/docs_portal.rs`.
4. Caddy выпускает TLS-сертификаты, включает HTTP/3 и сжатие и отдаёт медиа. Запросы к `/static/` передаются приложению Axum, которое обслуживает собранные файлы в обычном и контейнерном запуске.
5. **152-ФЗ РФ:** боевой VPS и PostgreSQL с ПДн граждан РФ размещаются на территории Российской Федерации.

## Docker Compose (продакшен и разработка)
- **`Dockerfile` (multi-stage):**
  1. Node.js устанавливает зависимости из `package-lock.json`, собирает Tailwind CSS и подготавливает локальные файлы HTMX и Alpine.js.
  2. Rustup устанавливает nightly из `rust-toolchain.toml`, затем выполняется `cargo build --release --locked`. Шаблоны Askama, SQL-миграции и документы из `docs/legal/` включаются в бинарник.
  3. Runtime-образ `debian:trixie-slim` запускает бинарник от непривилегированного пользователя `appuser` и обслуживает статику из `/app/static`.
- **`docker-compose.yml` (prod):**
  - `app` — бинарник `miropencart`, `depends_on: db (service_healthy)`, `.env`, volume `./storage:/app/storage`.
  - `db` — `postgres:19-bookworm`, volume `pg_data:/var/lib/postgresql`, `healthcheck` (`pg_isready`), `io_method=worker`, `scram-sha-256`, `restart: unless-stopped`.
  - `caddy` — reverse-proxy для `miropencart.ru`, `миропенкарт.рф` и `docs.miropencart.ru`.
- **`docker-compose.dev.yml` (dev):**
  - Поднимает локальный PostgreSQL 19 на `127.0.0.1:5432`. Приложение запускается нативно и слушает `127.0.0.1:8080`. Адреса для ссылок и проверки `Origin` задаются переменными `PRIMARY_ORIGIN` и `DOCS_ORIGIN`. Порядок запуска и задания пароля описан в [README.md](../../README.md#локальный-запуск).

## Бэкапы и правило переносимости
- Скрипт `scripts/backup-pg-s3.sh` делает `pg_dump -Fc` и синхронизирует `storage/` в S3-совместимое хранилище (Selectel / Yandex Object Storage / Timeweb S3).
- **Критерий переносимости:** полный переезд на новый VPS = 3 команды: `git pull` + `.env` → `docker compose up -d` → `pg_restore`.
- Запрещён любой vendor-lock; все секреты строго в `.env` (в репозитории только `.env.example`).
