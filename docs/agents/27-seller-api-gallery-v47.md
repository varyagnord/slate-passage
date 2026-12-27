# Релиз v47 — Расширение API продавца: галерея, медиа, релизы и SEO-поля

Релиз расширяет API продавца (`/api/v1/seller/modules/{id}`) для полноценного управления галереей, обложкой, видеообзорами, релизами и SEO-полями карточки без ручной работы в браузере.

## Что добавлено

1. **Управление галереей (`crates/app/src/routes/seller_gallery_api.rs`)**:
   - `GET /api/v1/seller/modules/{id}/gallery` — структурированное чтение скриншотов (`id`, `url`, `alt`, `position`, `is_cover`, `crop`), `card_cover`, `effective_cover`, `videos`, `featured_video` и актуальных лимитов.
   - `POST /api/v1/seller/modules/{id}/gallery/images` — загрузка нового изображения (`multipart/form-data` или сырой `image/*`, до 20 МиБ) через `services::media::import` без удержания блокировок БД на время конвертации, с опциональными `alt`, `position`, `crop`, `set_as_cover`, `photo`.
   - `PATCH /api/v1/seller/modules/{id}/gallery/images/{media_id}` — изменение подписи `alt`, области кадрирования `crop` / `clear_crop`, позиции в списке (`position`) и назначения обложки (`set_as_cover`).
   - `DELETE /api/v1/seller/modules/{id}/gallery/images/{media_id}` — удаление скриншота из галереи модуля с автоматическим сбросом `card_cover`, если обложка ссылалась на удалённый файл.
   - `PUT /api/v1/seller/modules/{id}/gallery` — атомарная декларативная синхронизация всей галереи (порядок изображений, подписи, обложка, до 12 видеообзоров и главное видео).
   - `PUT` и `DELETE /api/v1/seller/modules/{id}/gallery/cover` — назначение и сброс обложки карточки одним вызовом.
2. **Управление релизами и откат**:
   - `GET /api/v1/seller/modules/{id}/releases` — список до 50 последних релизов со статусами модерации и проверок (`release_status`, `security_scan_status`, `ocmod_check_status`), флагом `is_current` и батчевой загрузкой `module_release_files` (без N+1).
   - `POST /api/v1/seller/modules/{id}/releases/{release_id}/activate` — мгновенное переключение `modules.current_version` на любой ранее одобренный (`approved`) релиз для CI/CD-промоушена или отката.
3. **Расширение карточки (`GET` / `PATCH /api/v1/seller/modules/{id}`)**:
   - В `GET` аддитивно добавлены поля `card_cover`, `gallery_count`, `changelog_md`, `search_title`, `search_description` (с `FOR UPDATE OF m` при блокировке строки).
   - В `PATCH` добавлена поддержка `changelog_md`, `search_title` и `search_description` (с валидацией длины и upsert в `module_editorial`).
4. **Документация**:
   - Обновлена основная документация `docs/agents/10-seller-integrations.md` (сводная таблица эндпоинтов, правила галереи, коды ошибок и `curl`-рецепты).
   - Обновлён встроенный раздел помощи на странице `/seller/modules/{id}/integrations#help` (`seller_integrations.html` + `seller_integrations.rs`).

## Миграции БД

Новых миграций БД не требуется: все таблицы и триггер `module_edit_revision` (включающий `gallery_media`, `current_version`, `changelog_md`) уже присутствуют в схеме PostgreSQL 19.

## Безопасность

- Проверка Bearer-токена (`mcp_…`) и прав (`allow_edit` / `allow_releases`) выполняется до буферизации 20 МиБ тела загрузки.
- Каждая ссылка на медиафайл вне текущей галереи модуля проверяется по `media::image_location` и праву собственности в `media_images.uploaded_by = seller_id` (защита от подстановки чужих или внешних URL).
- Все изменяющие эндпоинты требуют `If-Match` (оптимистичная блокировка по `edit_revision`) и `Idempotency-Key` (защита от повторной доставки в `seller_api_actions`).
- На загрузку изображений действует дополнительный лимит 60 файлов за 5 минут на продавца.
