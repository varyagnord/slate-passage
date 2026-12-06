# AGENTS.md — Мир OpenCart (`miropencart.ru` / `миропенкарт.рф` / `docs.miropencart.ru`)

## 1. О проекте
**Мир OpenCart** — мультиязычный мульти-вендор маркетплейс модулей для OpenCart, ocStore, OpenCart.PRO и совместимых сборок, принадлежащий **ООО «АЛЬФА - ИТ»** (ИНН `2900000310`, КПП `290001001`, ОГРН `1232900006239`, директор Левчаткин В. А.).
- **Домены:** канонический `https://miropencart.ru`, 301-редирект с `https://миропенкарт.рф` (`xn--80ajkcbqcfk1c.xn--p1ai`), выделенный портал документации модулей на поддомене `https://docs.miropencart.ru`.
- **Модель:** продажи собственных и сторонних модулей, автоматическая или ручная модерация продавцов (переключается в админке), единая комиссия **15%**, финансовый ledger + холд выплат, агентская схема 54-ФЗ (CloudPayments / ЮKassa), реферальная программа для всех.
- **Коммуникации и контент:** карточка модуля с вкладками (Описание / Характеристики / Отзывы + ответы + рейтинг звёздочками / ссылка на `docs.miropencart.ru/<slug>`), личная переписка покупатель ↔ продавец с привязкой к карточке товара, живой чат на главной, форум на Rust, блог, стена авторов, заметный раздел связи с администрацией.
- **Мультиязычность + ИИ:** западные и СНГ языки (автоопределение при первом визите), автоперевод чата, межнациональных ЛС и всех статей блога через настраиваемый в админке OpenAI-совместимый эндпоинт + управляемая ИИ-активность в чате и на форуме.
- **Право и 152-ФЗ:** оферта, правила невозврата цифрового ПО (ст. 1235, 1286 ГК РФ), политика ПДн 152-ФЗ (опора на `opencarter.ru`, `easytokens.ru`, `easychat24.ru`), баннер cookies, журнал согласий в админке, удаление/анонимизация ПДн по запросу.

## 2. Правило актуальности Rust и зависимостей
- Перед обновлением или разработкой сверять версии по Rustup, Rust Edition Guide, crates.io и журналам изменений. Использовать **последнюю сборку Rust nightly** и **самую свежую опубликованную редакцию языка**, которую поддерживает Cargo, в том числе предварительную редакцию, когда она доступна. Текущая проверенная редакция — `2024`.
- Применять актуальные идиомы языка, стандартной библиотеки и Cargo. Задействовать доступные функции nightly, включая возможности компилятора и Cargo. Использовать экспериментальные API и `#![feature(...)]`, когда они упрощают код или приносят измеримую пользу. Для каждого такого включения фиксировать назначение и ссылку на задачу стабилизации.
- Проверять последние выпуски используемых крейтов, включая новые мажорные версии и prerelease. Брать самый свежий пригодный выпуск, переносить код на его актуальные API и включать нужные cargo features. Обновлять манифесты и lock-файлы после проверки сборки, миграций и связанных сценариев. Если последний выпуск приходится отложить из-за конкретной несовместимости, описывать причину рядом с зависимостью.
- Обновлять PostgreSQL до актуального поддерживаемого релиза. Перед изменениями схемы проверять нативные возможности текущей версии. Текущая ветка проекта — PostgreSQL 19.
- **Запрещено:** возвращать устаревшие крейты (`askama_axum`), добавлять Redis/Elasticsearch/RabbitMQ/MongoDB, использовать SPA-фреймворки (React/Vue/Leptos) в боевом фронтенде.

## 3. Карта агентской документации (читать профильный файл ДО изменений в зоне)
- `docs/agents/01-postgres-19.md` — протокол проверок БД, полный перечень современных фич PostgreSQL 17/18/19, поиск, очереди, граф совместимостей.
- `docs/agents/02-backend-askama-ui.md` — Axum 0.8+, Askama 0.16+ (`block =`, `#[askama::filter_fn]`, `FastWritable`), HTMX/SSE/WS, TipTap, видеохостинги (Rutube, YouTube, VK Video, Дзен, Vimeo), медиа (AVIF/GIF/WebP/MP4), авторизация (Пароль, Яндекс ID, VK ID, Passkeys), RBAC.
- `docs/agents/03-marketplace-payments-legal.md` — каталог, матрица версий OC/ocStore/PHP, скидки от количества и по времени, ledger 15% + холд, CloudPayments / ЮKassa 54-ФЗ (агентская схема), рефералка, 152-ФЗ, правила возврата ПО.
- `docs/agents/04-community-chat-ai.md` — чат на главной, ЛС покупатель↔продавец с `module_id`, форум на Rust, блог, стена авторов, связь с администрацией, ИИ-боты через кастомный OpenAI-совместимый API.
- `docs/agents/05-devops-docker-domains.md` — Docker Compose, multi-stage Dockerfile, Caddy (`miropencart.ru`, 301 с `миропенкарт.рф`, `docs.miropencart.ru`), S3-бэкапы, 152-ФЗ РФ-хостинг и переносимость.
- `docs/agents/06-i18n-multilingual-ai.md` — 12 языков (Запад + СНГ), автоопределение языка, автоперевод чата, ЛС и статей блога во все языки.
- `docs/agents/07-docs-portal-subdomain.md` — портал `docs.miropencart.ru`, host-based роутинг в Axum, редактор документации в кабинете автора, красивая интеграция в карточку модуля.
- `docs/design/DESIGN-RULES-AND-BANS.md` — строгие правила и запреты по дизайну и UI (anti-slop конституция, типографика, цвета, карточки, вкладки, доступность).
- `docs/design/SKILLS-AND-PROMPTS.md` — набор лучших скиллов и готовых промптов для ИИ-разработки интерфейса, карточек, форума, редактора и портала документации.
- `docs/legal/` — готовые тексты: `public-offer.md`, `software-refund-policy.md`, `privacy-policy-152fz.md`.

## 4. Полное дерево проекта (v1.0)
```text
miropencart/
├── AGENTS.md
├── README.md
├── Cargo.toml
├── rust-toolchain.toml
├── .env.example
├── .gitignore
├── Dockerfile
├── docker-compose.yml
├── docker-compose.dev.yml
├── Caddyfile
├── migrations/
│   ├── 20261206000001_init_schema.sql
│   └── 20261206000002_seed_data.sql
├── docs/
│   ├── agents/
│   │   ├── 01-postgres-19.md
│   │   ├── 02-backend-askama-ui.md
│   │   ├── 03-marketplace-payments-legal.md
│   │   ├── 04-community-chat-ai.md
│   │   ├── 05-devops-docker-domains.md
│   │   ├── 06-i18n-multilingual-ai.md
│   │   └── 07-docs-portal-subdomain.md
│   ├── design/
│   │   ├── DESIGN-RULES-AND-BANS.md
│   │   └── SKILLS-AND-PROMPTS.md
│   └── legal/
│       ├── public-offer.md
│       ├── software-refund-policy.md
│       └── privacy-policy-152fz.md
├── crates/
│   ├── app/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── main.rs
│   │       ├── config.rs
│   │       ├── error.rs
│   │       ├── i18n.rs
│   │       ├── state.rs
│   │       ├── routes/
│   │       │   ├── mod.rs
│   │       │   ├── catalog.rs
│   │       │   ├── docs_portal.rs
│   │       │   ├── chat.rs
│   │       │   ├── forum.rs
│   │       │   ├── blog.rs
│   │       │   ├── auth.rs
│   │       │   ├── payments.rs
│   │       │   ├── seller.rs
│   │       │   ├── admin.rs
│   │       │   └── legal.rs
│   │       └── services/
│   │           ├── mod.rs
│   │           ├── ai_service.rs
│   │           ├── ledger.rs
│   │           ├── payments.rs
│   │           └── video_embed.rs
│   └── templates/
│       ├── Cargo.toml
│       ├── src/lib.rs
│       ├── templates/
│       │   ├── base.html
│       │   ├── home.html
│       │   ├── module_detail.html
│       │   ├── docs_portal.html
│       │   ├── seller_editor.html
│       │   ├── forum.html
│       │   ├── chat_widget.html
│       │   └── legal_page.html
│       └── static/
│           ├── css/app.css
│           └── js/tiptap-editor.js
└── scripts/
    └── backup-pg-s3.sh
```

## 5. Базовые инженерные инварианты
- Деньги — исключительно в копейках (`BIGINT`), комиссия **15%** фиксируется через неизменяемый `ledger_entries`.
- Все платежные вебхуки и начисления строго идемпотентны (`INSERT ... ON CONFLICT DO SELECT`).
- Любой пользовательский HTML (TipTap, форум, документация, отзывы) санитизируется на сервере через `ammonia` перед сохранением.
- Никаких `unwrap()`/`expect()` в HTTP-обработчиках; все ошибки маппятся в `AppError`.
- Перед любой UI-задачей обязательно проверять чек-лист из `docs/design/DESIGN-RULES-AND-BANS.md`.
