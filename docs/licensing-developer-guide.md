# Руководство разработчика: «Мир OpenCart Licensing», Подписки и Водяные знаки

Этот документ — готовая пошаговая инструкция для авторов модулей OpenCart 2.3 / 3.x / 4.x, как подключить встроенный сервер лицензий **«Мир OpenCart Licensing»**, отложенную активацию доменов, рекуррентные подписки и 4-слойную защиту архивов от сливов.

---

## 1. Почему «Мир OpenCart Licensing» защищён от универсального патчера

Главная проблема типовых маркетплейсных серверов активации — общий файл-библиотека (например, `system/library/market_license.php`), из-за которого злоумышленники пишут один патч на все модули площадки.

В «Мир OpenCart» эта атака закрыта архитектурно:
1. **Отдельная пара ключей Ed25519 + уникальная `module_salt` для каждого модуля** (`module_signing_keys`). Подделать ответ сервера через `/etc/hosts` или переиспользовать ключ от другого модуля криптографически невозможно.
2. **Встраивание inline-проверки внутрь бизнес-кода ДО кодирования в ionCube / SourceGuardian.** В кабинете автора генерируется персональный PHP-блок и опциональный `MiroLicenseGuard.php` (`/seller/modules/{id}/licensing/sdk.php`). Для максимальной стойкости метод `verifyOfflineLease()` нужно встроить прямо в рабочий контроллер/модель модуля (и смешать с бизнес-логикой), а не класть отдельным открытым файлом.
3. **Оффлайн-лиз Ed25519 на 14 дней.** Магазин покупателя не зависит от доступности API маркетплейса: проверка выполняется локально за 0 мс через встроенную в PHP функцию `sodium_crypto_sign_verify_detached()`, а продление лиза выполняется раз в сутки из админки OpenCart.

---

## 2. Пошаговое подключение в OpenCart 2.3 / 3.x / 4.x

### Шаг 1. Получите ключи и PHP SDK в кабинете автора
Откройте **Кабинет автора → Мои модули → Интеграции → Лицензирование** (или API `GET /seller/modules/{id}/licensing`):
- Скопируйте ваш `ed25519_public_b64` и `module_salt`.
- Скачайте готовый `MiroLicenseGuard.php` (`GET /seller/modules/{id}/licensing/sdk.php`) или скопируйте компактный inline-блок.

### Шаг 2. Активация ключа в админке модуля (`admin/controller/...`)
Когда покупатель сохраняет ключ лицензии (`MOC-XXXX-XXXX-XXXX-XXXX`) в настройках модуля, вызовите онлайн-активацию и сохраните подписанный Ed25519-лиз в `oc_setting`:

```php
// OpenCart 3.x / 4.x — при сохранении настроек модуля
$res = MiroLicenseGuard_seoprooc4::activateOrRefresh(
    $this->request->post['module_seopro_license_key'],
    VERSION
);

if ($res['ok']) {
    $this->model_setting_setting->editSetting('module_seopro_lease', [
        'module_seopro_lease_json' => json_encode($res['lease']),
    ]);
}
```

### Шаг 3. Быстрая оффлайн-проверка на витрине (`catalog/controller/...`)
На витрине **никогда не делайте HTTP-запросы** — проверяйте только локальную подпись Ed25519:

```php
$lease = json_decode((string)$this->config->get('module_seopro_lease_json'), true);
if (!MiroLicenseGuard_seoprooc4::verifyOfflineLease($lease)) {
    // Мягкая деградация или уведомление администратору
    return;
}
```

### Шаг 4. Ежедневное тихое продление лиза и проверка обновлений в админке
Раз в 24 часа при заходе в админку модуля обновляйте лиз и проверяйте наличие свежей версии через `POST /api/v1/license/check-update`:

```php
$upd = MiroLicenseGuard_seoprooc4::checkUpdate('3.4.0', $savedLicenseKey);
if (!empty($upd['update_available'])) {
    // Показать бейдж «Доступна версия {$upd['latest_version']}»
    // Если $upd['updates_entitled'] === false — предложить продлить подписку на обновления
}
```

---

## 3. Справочник HTTP API лицензирования

| Метод и URL | Назначение | Кэширование |
|---|---|---|
| `POST /api/v1/license/activate` | Первичная активация и выдача Ed25519 offline lease | Moka L1 (5 мин) + 45s negative cache |
| `POST /api/v1/license/verify` | Продление оффлайн-лиза / проверка статуса подписки | Moka L1 + PG 19 Index-Only Scan + `LISTEN license_invalidations` |
| `POST /api/v1/license/check-update` | Лёгкая проверка новой версии и права на обновления | Moka L1 (5 мин) |

Пример запроса `POST /api/v1/license/verify`:
```json
{
  "license_key": "MOC-7F9A-4B12-90E1-33C4",
  "module_slug": "seo-pro-oc4",
  "domain": "https://www.shop.ru/",
  "oc_version": "4.1.0.0",
  "php_version": "8.4.2"
}
```

---

## 4. Отложенная активация доменов в вебхуках автора

Если в настройках модуля включена опция **`allow_deferred_domains`** (удобно для студий и покупок впрок):
1. В момент оплаты в вебхук `order.paid` явно приходят поля:
   - `"activation_mode": "deferred"`
   - `"assigned_slots": 0`
   - `"pending_slots": 3`
   - `"license_domains": []`
2. Позже, когда покупатель введёт основной и тестовый домен в `/account`, площадка автоматически:
   - активирует слот в `license_grants`,
   - отправляет вебхук **`license.domains_assigned`** с новым `license_key`, `main_domain`, `test_domain` и `remaining_pending_slots`.

---

## 5. Подписки для авторов (`active_license` vs `updates_support`)

- **`updates_support`** — установленный модуль работает бессрочно; по окончании подписки закрываются только скачивания новых релизов и приоритетная поддержка.
- **`active_license` (SaaS)** — лицензия действует, пока активна подписка (включая льготный grace-период 5 дней с dunning-повторами T+1 / T+3 / T+5).

Взаимодействие с вашим сервером:
- **Push-вебхуки (HMAC-SHA256):** `subscription.created`, `subscription.renewed`, `subscription.past_due`, `subscription.canceled`.
- **Pull Introspection API:** `GET /api/v1/seller/subscriptions/{id}` с заголовком `Authorization: Bearer <seller_api_token>`.

---

## 6. 4-слойная маркировка архивов в реальном времени и поиск сливов

При каждом платном скачивании `.ocmod.zip` площадка за < 10 мс на лету встраивает 4 независимых канала без персональных данных внутри архива (zero-PII):
1. **ZIP Extra Field `0x4D43`** — непрозрачный AES-256-GCM токен.
2. **Перестановка Central Directory по коду Лемера** — распакованные файлы идентичны побайтово (`diff -ru` ничего не видит).
3. **DOS 2-sec LSB Tardos-код** — 64-битный антиколлизионный код в младших битах времени модификации.
4. **EOCD Build Tag + AST-безопасный маркер в `install.xml`** — переживает даже полную распаковку и перепаковку (`unzip && zip -r`), никогда не затрагивая `.php` и бинарники ionCube.

Если вы нашли слитый архив на варезнике — загрузите его в **Кабинете автора → Инспектор утечек** (`POST /seller/modules/{id}/watermark-inspect`). Даже если пират срезал Extra Field и комментарий ZIP, инспектор выполнит поиск по `install.xml` и по расстоянию Хэмминга 64-битного Tardos-кода в PostgreSQL 19.
