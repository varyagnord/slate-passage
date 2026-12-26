# 18. Почтовые рассылки, дайджест блога и RFC 8058 (Патч v39)

Этот документ фиксирует архитектуру и критические инварианты системы почтовых подписок на новости площадки и статьи блога в `miropencart`, чтобы будущие инженеры и ИИ-агенты не нарушили требования 152-ФЗ / 38-ФЗ «О рекламе», доставляемость и производительность.

## 1. Зачем нужна отдельная подписка на новости

- **Разделение контуров (репутация домена):** новостные дайджесты и статьи блога **никогда** не смешиваются с транзакционными письмами (коды входа, чеки 54-ФЗ, выплаты авторам). Для рассылки предусмотрен изолированный SMTP-поток `NEWSLETTER_SMTP_*` / `NEWSLETTER_FROM` (с fallback на `SMTP_*` в dev).
- **Гранулярность тем:** подписчик может независимо включать/отключать `topic_digest_blog` (еженедельный дайджест), `topic_site_news` (релизы и новости площадки) и `topic_exchange_demand` (спрос на модули для авторов/студий).
- **Double Opt-In (152-ФЗ / 38-ФЗ):** гости подтверждают адрес по одноразовому `confirm_token` (TTL 72ч) с 5-минутной защитой от флуда в Moka L1 (`allow_newsletter_confirm_send`). Авторизованные пользователи с подтверждённым e-mail подписываются в 1 клик без повторного подтверждения.

## 2. Отписка в 1 клик (RFC 8058) и центр управления без логина

- В каждом новостном письме выставляются заголовки `List-Unsubscribe: <https://.../unsubscribe/newsletter/{token}>` и `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (`crates/app/src/services/mail.rs`).
- `POST /unsubscribe/newsletter/{token}` обрабатывает автоматическую 1-клик отписку от Яндекс Почты, Mail.ru, Gmail и Apple Mail **без требования сессии и Origin** и возвращает `200 OK`.
- `GET /unsubscribe/newsletter/{token}` сразу отписывает от новостей, явно сообщает, что чеки 54-ФЗ и заказы продолжат приходить, и даёт возможность вернуть подписку или оставить только нужные темы (`POST /unsubscribe/newsletter/{token}/prefs`, уже с проверкой `require_same_origin`).
- В ЛК (`/account/notifications#newsletter-prefs`) те же настройки синхронизируются через `POST /account/notifications/newsletter`.

## 3. Архитектура производительности (Rust 2024 + PG19 + Moka + HTMX 4 + SSE)

1. **PostgreSQL 19 (миграция `188`):**
   - Covering (`INCLUDE`) и partial-индексы (`idx_nl_subs_active_topics_cov`, `idx_nl_subs_user_cov`, `idx_nl_deliveries_claim`, `idx_nl_issues_recent_cov`) для Index-Only Scans.
   - Графовая функция `newsletter_recommend_modules(user_id, 2)`: `WITH RECURSIVE` обход на 2 шага по графу совместного избранного `favorite_pairs` (с защитой от циклов) + буст подтверждённой совместимости `module_compatibility_evidence` под реальные магазины пользователя из `customer_stores` (OpenCart/ocStore).
   - Set-based постановка в очередь за один SQL-запрос + `FOR UPDATE OF d SKIP LOCKED` с 2-минутным lease и rate-limiting (`max_per_minute`) в `services/newsletter.rs`.
   - Идемпотентность автоматического пятничного дайджеста через частичный уникальный индекс `idx_nl_issues_weekly_once (iso_week_key)`.
   - Каскадная очистка PII при 152-ФЗ анонимизации (`trg_clear_anonymized_newsletter`).
2. **Moka L1 + PG LISTEN/NOTIFY + Axum SSE + HTMX 4:**
   - Настройки и KPI-метрики админки кэшируются в `SiteCache` с мгновенной O(1)-инвалидацией по `newsletter_epoch`.
   - Публичные формы на `/blog`, `/blog/:slug`, `/news` и в футере (`base.html`) не загрязняют гостевой Moka L2 кэш — для авторизованных пользователей кнопка «Подписаться в 1 клик» подгружается точечно через `hx-get="/newsletter/me-bar"`.
   - В админке `/admin/newsletter` прогресс отправки и счётчики обновляются в реальном времени через PG `LISTEN/NOTIFY` (`miro_newsletter_live`) → `ChatHub` → Axum SSE (`/admin/newsletter/stream`) → HTMX 4 `outerMorph` (`newsletter-desk.js`), без `setInterval` и перезагрузок страницы.

## 4. Критические инварианты (DO NOT BREAK)

1. **НИКОГДА не требуйте авторизацию или `Origin` на `POST /unsubscribe/newsletter/{token}`** — это сломает RFC 8058 One-Click Unsubscribe в Яндекс Почте, Mail.ru и Gmail.
2. **НИКОГДА не убирайте заголовки `ListUnsubscribe` и `ListUnsubscribePost`** из `send_newsletter_confirm` и `send_newsletter_issue_email`.
3. **НИКОГДА не предвыбирайте чекбоксы согласия на рассылку** в формах регистрации или оформления заказа (нарушение 38-ФЗ / 152-ФЗ).
4. **НИКОГДА не подмешивайте персональный e-mail пользователя в гостевые шаблоны `/blog`, `/news`, `base.html`** — используйте `/newsletter/me-bar` с `no-store`, чтобы не сломать общий Moka L2 кэш страниц.
5. **НИКОГДА не удаляйте каскадный триггер `trg_clear_anonymized_newsletter`** и не храните сырые адреса в `newsletter_deliveries`.
