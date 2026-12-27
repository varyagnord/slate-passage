# Вебхуки и API автора

В карточке своего модуля откройте «Интеграции». Для штатного аккаунта путь
`/seller/modules/{id}/integrations`. Владелец с административным аккаунтом
открывает тот же экран из редактора модуля в админке.

## Приём событий

Сохраните публичный HTTPS-адрес. Выпустите секрет подписи и сохраните его на
сервере получателя. Включите рассылку после успешного теста в журнале. Перейдите
на новый секрет в течение суток после ротации. В этот период отправитель
добавляет обе подписи в один заголовок.

Покупка и возврат записываются вместе с событием доставки. Повтор
использует тот же `webhook-id`, актуальную метку времени и новую подпись.
Подтверждайте событие ответом HTTP 2xx после своей транзакции. Храните ID
события с уникальным ограничением вместе с состоянием выданной лицензии. У
частичного и полного возврата разные события. При обработке возврата
учитывайте статус и сумму. Доставки могут приходить в другом порядке.

| Поле | Содержимое |
| --- | --- |
| `id,type,version,occurred_at,test` | Метаданные события |
| `data.order_id,item_id,module_id,module_title,quantity,status` | Купленная позиция |
| `data.amounts` | Цена единицы, оплата, комиссия, начисление автору и, при возврате, возврат покупателю и списание у автора |
| `data.domains` | Список пар `main` и `test` по лицензиям |

Деньги передаются целыми копейками. Начисление отражает покупку до снятия
холда. Статусы возврата — `partially_refunded` и `refunded`. Тест имеет
тип `webhook.test` и поле `test: true`. Email и платёжных реквизитов в
событиях нет. Поля суммы и доменов можно отключить. Рабочие и тестовые
домены включаются в форме покупки отдельно. Если ранее для модуля был
включён «Стриж», он продолжает привязывать рабочие домены.

Для PHP скачайте класс в кабинете. Пример обработчика:

```php
require __DIR__ . '/miropencart-webhook.php';

try {
    $event = \MiroOpenCart\Webhook::verify($_SERVER, file_get_contents('php://input'), getenv('MIROCART_WEBHOOK_SECRET'));
} catch (\RuntimeException | \JsonException $error) {
    http_response_code(400);
    exit;
}

if ($event['test']) {
    http_response_code(204);
    exit;
}

// Здесь примените событие и запишите $event['id'] в одной транзакции.
http_response_code(204);
```

Ответ `{"message":"Ключ активации: …"}` с Content-Type
`application/json` на `order.paid` добавляет отдельное ЛС.
Верните тот же ответ при повторной доставке. Шаблон автора отправляется
сразу после оплаты и не зависит от доступности вашего сервера.
Поддерживаются `{module}`, `{order_id}`, `{quantity}`.

## API карточки, галереи и релизов

Передайте `Authorization: Bearer mcp_…`. Токен действует для выбранного модуля и содержит отдельные права:
- **запись карточки** (`allow_edit`) — `PATCH` карточки и все изменяющие операции галереи;
- **релизы** (`allow_releases`) — загрузка архивов (`POST /releases`) и переключение активной версии (`POST /releases/{release_id}/activate`);
- **ЛС покупателям** (`allow_messages`) — отправка сообщений по оплаченным позициям (`POST /purchases/{item}/messages`).

Чтение карточки (`GET`), галереи (`GET /gallery`) и списка релизов (`GET /releases`) доступно любому активному токену этого модуля. После 180 дней требуется выпустить новый токен. Все ответы возвращаются с заголовком `Cache-Control: no-store`.

### Заголовки согласованности и идемпотентности

- **`Idempotency-Key`** (обязателен на всех изменяющих запросах `POST`/`PUT`/`PATCH`/`DELETE`): ASCII-строка 1–96 символов (`[A-Za-z0-9._-]`). Повторяйте ключ только при точно таком же теле запроса — повтор вернёт сохранённый ответ без повторного действия; другой payload с тем же ключом вернёт `409 idempotency_key_reused`.
- **`If-Match`** (обязателен при изменении карточки, галереи и релизов): точное значение `ETag` из последнего ответа (например `If-Match: "14"`). Любое изменение карточки, галереи или активной версии инкрементирует `edit_revision` триггером в PostgreSQL и возвращает свежий `ETag` в ответе.

### Сводная таблица эндпоинтов

Базовый префикс: `/api/v1/seller/modules/{id}` (а также `GET /api/v1/seller/subscriptions/{sub_id}` для интроспекции подписок).

| Метод | Путь | Право токена | Назначение |
| --- | --- | --- | --- |
| `GET` | `/` | любой активный | Карточка модуля (`title`, `summary`, `description_html`, `price_kopecks`, `card_cover`, `gallery_count`, `changelog_md`, `search_title`, `search_description`, `current_version`, `revision`) и `ETag` |
| `PATCH` | `/` | `allow_edit` | Частичное обновление полей карточки: `title`, `summary`, `description_html`, `category_id`, `price_kopecks`, `video_url`, `changelog_md`, `search_title`, `search_description` |
| `GET` | `/gallery` | любой активный | Полная структура галереи: массив `images` (`id`, `url`, `alt`, `position`, `is_cover`, `crop`), `card_cover`, `effective_cover`, `videos`, `featured_video`, `limits` и `ETag` |
| `POST` | `/gallery/images` | `allow_edit` | Загрузка нового изображения в галерею (`multipart/form-data` с полем `file` или сырой `image/png\|jpeg\|webp\|avif\|gif`) с конвертацией через медиасервис, опциональными `alt`, `position`, `crop`, `set_as_cover`, `photo` |
| `PATCH` | `/gallery/images/{media_id}` | `allow_edit` | Изменение подписи `alt`, области кадрирования `crop` (`clear_crop: true`), позиции `position` (перестановка) или флага `set_as_cover` для существующего изображения |
| `DELETE` | `/gallery/images/{media_id}` | `allow_edit` | Удаление изображения из галереи модуля (если оно было назначено `card_cover`, обложка автоматически сбрасывается на стандартную) |
| `PUT` | `/gallery` | `allow_edit` | Атомарная декларативная синхронизация всей галереи: порядок и подписи `images`, `card_cover`, список видеообзоров `videos` и `featured_video` |
| `PUT` | `/gallery/cover` | `allow_edit` | Назначение обложки карточки (`{"media_id":"…"}` или `{"url":"/media/images/….avif"}`) |
| `DELETE` | `/gallery/cover` | `allow_edit` | Сброс отдельной обложки карточки (витрина вернётся к первому скриншоту галереи) |
| `GET` | `/releases` | любой активный | Список релизов модуля (до 50 последних) с их статусом модерации (`release_status`), `security_scan_status`, `ocmod_check_status`, `is_current`, `changelog_md` и массивом файлов (`id`, `label`, `filename`, `size_bytes`, `sha256`) |
| `POST` | `/releases` | `allow_releases` (+ `allow_edit` при `changes`) | Multipart-загрузка архива (`version`, `label`, `file` и необязательный JSON `changes` с полями карточки и `make_current`) |
| `POST` | `/releases/{release_id}/activate` | `allow_releases` | Переключение `current_version` на любой ранее одобренный (`approved`) релиз — мгновенный откат или промоушен версии из CI/CD |
| `POST` | `/purchases/{item}/messages` | `allow_messages` | Отправка ЛС покупателю по оплаченной позиции (`message` и необязательный `lang`) |

### Управление галереей и медиа

1. **Загрузка скриншота (`POST /gallery/images`)**:
   - **Multipart** (`Content-Type: multipart/form-data`): обязательное поле `file` (или `image`, до 20 МиБ), опционально `alt` (до 160 символов), `position` (индекс с 0), `set_as_cover` (`true`/`1`), `photo` (`true` для фотографий вместо скриншотов UI), `crop` (JSON `[x, y, w, h]` в процентах `0..100`).
   - **Сырое изображение** (`Content-Type: image/png|image/jpeg|image/webp|image/avif|image/gif`): бинарное тело файла + опциональные заголовки `X-Image-Alt`, `X-Image-Position`, `X-Set-As-Cover`, `X-Image-Photo`, `X-Image-Crop`.
   - Изображение проверяется по сигнатурам, лимитам пикселей/кадров, очищается от EXIF и перекодируется в AVIF/WebP/PNG. Повторная загрузка байтово идентичного файла того же продавца дедуплицируется медиасервисом. Лимит частоты загрузок — 60 изображений за 5 минут на продавца.
2. **Удаление изображения (`DELETE /gallery/images/{media_id}`)**:
   - Удаляет скриншот из `gallery_media` модуля по его UUID (`id` из `GET /gallery` или `POST /gallery/images`).
   - Если удаляемое изображение было установлено как `card_cover`, сервер автоматически сбрасывает `card_cover` (`"cover_cleared": true`), чтобы карточка не ссылалась на удалённый кадр. Сам объект в `media_images` не уничтожается физически, поэтому общие иллюстрации в документации или других карточках автора не ломаются.
3. **Перестановка, подписи и кадрирование**:
   - Точечно: `PATCH /gallery/images/{media_id}` с любым подмножеством полей `alt`, `position`, `crop`, `clear_crop`, `set_as_cover`.
   - Целиком (идеально для декларативного CI/CD): `PUT /gallery` с полями `images` (массив объектов `{id|url, alt, crop}` в нужном порядке), `card_cover` (`""` для сброса), `videos` (`[{url, title, in_gallery}]`, до 12 поддерживаемых видеохостингов), `featured_video` (`""` для сброса).
   - **Безопасность медиа**: при `PUT /gallery` и `PUT /gallery/cover` любой URL вне текущей галереи модуля должен иметь канонический вид `/media/images/{uuid}.{ext}` и принадлежать текущему продавцу (`media_images.uploaded_by = seller_id`). Внешние ссылки и чужие медиафайлы отклоняются (`422 invalid_media_url` / `media_not_owned`).
4. **Ограничения галереи**: до 12 изображений, до 12 видеообзоров, `alt` и `title` видео — до 160 символов, URL видео — до 600 байт, максимальный размер исходного файла изображения — 20 МиБ.

### Примеры запросов (`curl`)

```bash
# 1. Получить карточку и свежий ETag
curl -fsS -D headers.txt -H "Authorization: Bearer $MIROPENCART_TOKEN" \
  "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID"
ETAG=$(awk 'tolower($1)=="etag:" {gsub(/\r/,"",$2); print $2}' headers.txt)

# 2. Обновить цену, SEO и список изменений
curl -fsS -X PATCH "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID" \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: card-2026-01" -H "Content-Type: application/json" \
  -D headers.txt \
  --data '{"price_kopecks":149000,"changelog_md":"## 2.1.0\n- Поддержка OpenCart 4.1","search_title":"Модуль доставки для OpenCart"}'
ETAG=$(awk 'tolower($1)=="etag:" {gsub(/\r/,"",$2); print $2}' headers.txt)

# 3. Загрузить скриншот в галерею и сразу сделать его обложкой
curl -fsS -X POST "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID/gallery/images" \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-upload-01" -D headers.txt \
  -F 'file=@screen-1.png' -F 'alt=Настройки интеграции в админке OpenCart' \
  -F 'position=0' -F 'set_as_cover=true'
ETAG=$(awk 'tolower($1)=="etag:" {gsub(/\r/,"",$2); print $2}' headers.txt)

# 4. Переименовать подпись и переставить скриншот на позицию 1
curl -fsS -X PATCH "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID/gallery/images/$MEDIA_ID" \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-patch-01" -H "Content-Type: application/json" \
  -D headers.txt --data '{"alt":"Экран настройки тарифов","position":1}'
ETAG=$(awk 'tolower($1)=="etag:" {gsub(/\r/,"",$2); print $2}' headers.txt)

# 5. Удалить лишний скриншот из галереи
curl -fsS -X DELETE "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID/gallery/images/$MEDIA_ID" \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-delete-01" -D headers.txt
ETAG=$(awk 'tolower($1)=="etag:" {gsub(/\r/,"",$2); print $2}' headers.txt)

# 6. Получить список релизов и переключить активную версию (откат / промоушен)
curl -fsS -H "Authorization: Bearer $MIROPENCART_TOKEN" \
  "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID/releases"
curl -fsS -X POST "https://miropencart.ru/api/v1/seller/modules/$MODULE_ID/releases/$RELEASE_ID/activate" \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: rollback-2-0-0"
```

### Коды ошибок API

| HTTP | `error` | Причина |
| --- | --- | --- |
| `400` | `idempotency_key_required` / `invalid_multipart` | Отсутствует/некорректен `Idempotency-Key` или повреждён multipart |
| `401` | `invalid_token` | Неверный, отозванный или просроченный токен `mcp_…` |
| `403` | `edit_scope_required` / `releases_scope_required` / `messages_scope_required` | У токена не включено нужное право |
| `404` | `not_found` | Модуль, изображение галереи, релиз или позиция заказа не найдены |
| `409` | `idempotency_key_reused` / `release_not_approved` | Повтор ключа с другим телом запроса или попытка активировать не одобренный релиз |
| `412` | `module_changed` | Переданный `If-Match` устарел — обновите `ETag` через `GET` |
| `413` | `image_too_large` | Размер изображения превышает 20 МиБ |
| `415` | `unsupported_media_type` | Для `POST /gallery/images` нужен `multipart/form-data` или `image/*` |
| `422` | `gallery_limit_reached` / `media_not_owned` / `invalid_media_url` / `invalid_image` / `invalid_alt` / `invalid_crop` / `duplicate_image` / `invalid_video_url` / `video_limit_reached` | Нарушены лимиты галереи, формат изображения/видео или права на медиафайл |
| `428` | `if_match_required` | Не передан заголовок `If-Match` |
| `429` | `rate_limit` | Превышен лимит запросов (120/мин по токену или 60 загрузок изображений за 5 мин) |

Для релиза `POST /releases` поле `changes` принимает поля карточки и `make_current`. Сохранение карточки и регистрация ZIP выполняются атомарно. Получателя сообщения в `POST /purchases/{item}/messages` платформа определяет по оплаченной позиции. Тестовые и полностью возвращённые позиции недоступны для отправки.

## Развёртывание

Для шифрования секретов включите `SELLER_WEBHOOK_KEY` из закрытого файла
окружения сервиса и резервного хранилища. Значение генерируется командой
`openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`. Compose подхватывает ключ
из `.env`. Воркер запускается вместе с приложением и использует PostgreSQL.
Новый контейнер для очереди не требуется. Проверяйте доступ к публичным
HTTPS-адресам по TCP 443 и действительный CA получателя.

Публичный поиск использует `pg_trgm`, полнотекстовый индекс и индекс начала
названия. Семантический резерв включается для авторизованных пользователей
при отсутствии текстовых результатов, наличии индекса документации и
включённом pgvector в настройках EasyTokens. Подсказки работают локально.
