# Мир OpenCart

Маркетплейс модулей OpenCart и ocStore на Rust, Axum, Askama и PostgreSQL. Витрина и портал документации обслуживаются одним приложением.

## Rust и зависимости

Используем последнюю сборку **Rust nightly**, самую свежую поддерживаемую редакцию языка и актуальные возможности компилятора, Cargo и стандартной библиотеки. На 6 декабря 2026 года проект проверяется на **Rust 1.102.0-nightly** с редакцией **Rust 2024**. В nightly уже работает параллельный фронтенд компилятора. [Rust Edition Guide](https://doc.rust-lang.org/nightly/edition-guide/) · [Rust Compiler Team](https://blog.rust-lang.org/2026/11/16/enabling-parallel-frontend-on-nightly/)

При обновлении сверяем последние версии прямых зависимостей на crates.io, включая мажорные обновления и prerelease, переходим на новые API и включаем используемые cargo features. Обновляем `Cargo.toml` и `Cargo.lock` вместе. Команда `cargo update` обновляет версии в пределах диапазонов манифеста. При сборке фиксируем версии зависимостей командами `cargo build --locked` и `npm ci`, а версию nightly проверяем через `rustc -Vv`. Полное правило описано в [AGENTS.md](AGENTS.md#2-правило-актуальности-rust-и-зависимостей).

## Локальный запуск

Понадобятся Rustup, Docker Compose и Node.js 24+.

1. Скопируйте `.env.example` в `.env`. Задайте случайный `POSTGRES_PASSWORD` и подставьте его в `DATABASE_URL`. Для локальной разработки укажите хост базы `127.0.0.1` и настройте адреса сайта.

   ```dotenv
   APP_HOST=127.0.0.1
   APP_PORT=8080
   PRIMARY_ORIGIN=http://localhost:8080
   DOCS_ORIGIN=http://docs.localhost:8080
   AI_API_KEY=
   ```

2. Запустите БД и соберите приложение и стили.

   ```bash
   rustup update nightly
   docker compose -p miropencart-local -f docker-compose.dev.yml up -d --wait
   npm ci --ignore-scripts
   npm run build
   cargo build --locked
   ```

3. В Bash задайте пароль суперадминистратора. Команда читает пароль из стандартного ввода, применяет миграции и сохраняет хеш Argon2id. Логин из начальных данных — `alfa_it`. Пароль задаётся оператором, от 16 до 1024 байт.

   ```bash
   read -rsp 'Пароль администратора: ' admin_password
   printf '\n'
   printf '%s' "$admin_password" | target/debug/miropencart-app set-admin-password alfa_it
   unset admin_password
   ```

4. Запустите `target/debug/miropencart-app`. Откройте [витрину](http://localhost:8080/), [панель администратора](http://localhost:8080/admin) или [портал документации](http://docs.localhost:8080/).

Панель администратора позволяет менять режим одобрения продавцов и просматривать журнал согласий. Новая установка содержит демонстрационные карточки и документацию.

## Контейнерная сборка

В основном Compose задайте в `.env` значение `APP_HOST=0.0.0.0`, адрес БД на хосте `db` и HTTPS-адреса сайта. Dockerfile собирает фронтенд, компилирует Rust на nightly и копирует результаты в контейнер с непривилегированным пользователем. Команда запуска — `docker compose up -d --build`.

Для задания пароля в контейнере передайте его через stdin в `docker compose run --rm -T app set-admin-password alfa_it`. Caddy передаёт запросы приложения и статики Axum и обслуживает каталог медиа.

## Дополнительная документация

- [Архитектура и инструкции](AGENTS.md)
- [Backend, шаблоны и авторизация](docs/agents/02-backend-askama-ui.md)
- [Docker Compose и домены](docs/agents/05-devops-docker-domains.md)
- [Правила дизайна](docs/design/DESIGN-RULES-AND-BANS.md)
