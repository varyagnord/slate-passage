# v44: Универсальная офлайн-песочница RED (GR-10), замкнутый цикл спроса (GR-07) и гибкий конструктор комиссий 0%/5% (GR-05)

Дата сборки: 26 декабря 2026 · База: `main @ 92afa34` · Миграции: `20261226000212`–`20261226000214` (существующие 200 миграций `<= 211` не изменялись).

## 1. Универсальный офлайн-профиль RED-лаборатории (GR-10)

### 1.1 Пятиуровневая изоляция без доступа во внешнюю сеть (Zero-Egress)
Сторонние модули OpenCart никогда не могут выполнить исходящий запрос с IP-адреса сервера RED:
1. Хост RED: `systemd-run -p PrivateNetwork=yes -p RestrictAddressFamilies=AF_UNIX`.
2. Гипервизор QEMU: `-nic none -sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny`.
3. Гостевая ВМ (`lab/start.sh` + `lab/check.py`): проверка `test "$(ls /sys/class/net)" = lo` и контроль пустых внешних шлюзов в `/proc/net/route` (`verify_network_isolation`).
4. Chroot PHP (`zz-sandbox.ini`): `allow_url_fopen = Off`, `allow_url_include = Off`, `default_socket_timeout = 2`, `disable_functions = exec,shell_exec,system,passthru,popen,proc_open,pcntl_exec,dl`. Пароль админки и `report.json` хранятся строго за пределами chroot.
5. Chromium (`lab/screens.py`): `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1 , EXCLUDE localhost` + сбор серьёзных ошибок JS-консоли + сканирование логов PHP/веб-сервера на `outbound_attempts`.

### 1.2 Профиль `generic_ocmod` и честные уровни доказательства
- Миграция `20261226000212_red_lab_universal_profile.sql`: добавляет `lab_profile` (`strizh`, `strizh_lite`, `generic_ocmod`), `evidence_tier` (`verified_deep`, `generic_smoke`, `not_applicable`), `network_isolation`, `ocmod_not_found_count`, `leftover_tables`, `latency_ratio`, `outbound_attempts`, `priority`, `superseded_by`.
- `lab/check.py`: сохраняет глубокие сценарии для `strizh`/`strizh-lite` и добавляет 7-шаговый цикл `generic_ocmod`: безопасность архива (Zip Slip, симлинки, лимит 128 МиБ, защита файлов ядра OpenCart) → автодетекция OC 4 (`install.json`) / OC 3 / OC 2.3 / `.ocmod.xml` → установка + `modification/refresh` + разбор `ocmod.log` (`NOT FOUND`/`ERROR`) → активация расширений и открытие настроек (`HTTP 200`, отсутствие Fatal/Parse/Exception) → проверка сохранения маркера обновления (`oc_setting`) → 6 страниц витрины/админки + контроль деградации скорости (`> 3.0x`) + универсальные скриншоты Chromium (`storefront`, `product`, `settings`) → чистое удаление (`uninstall`) и аудит оставшихся файлов/таблиц.
- Опциональный декларативный `miro-lab.json`: разрешает только whitelisted маршруты OpenCart и CSS-селекторы (никаких shell-команд).
- Защита очереди RED (`seller_bundle.rs` + `lab/worker.py`): квота 3 кандидата/час на автора, автозамена старого `queued`-кандидата того же модуля, приоритет обновлений опубликованных модулей, очистка `release_inputs.content` через 7 дней и запись проверенной матрицы в `module_compatibility_evidence` + показ честного бейджа в карточке модуля (`/module/{slug}`) и `/seller/lab`.

## 2. Замкнутый цикл спроса покупателей (GR-07)

- Миграция `20261226000213_demand_watch_loop.sql`: `modules.demand_topics TEXT[]`, `developer_demand_watches.unsubscribed_at`, таблица идемпотентности `demand_watch_deliveries` (`UNIQUE (watch_id, module_id)`), GIN-индекс по опубликованным модулям и покрывающий частичный индекс по активным подпискам.
- Витрина пустого поиска (`catalog_results.html` + `POST /demand/watch` + `POST /api/v1/demand/watch`): если поиск ничего не нашёл, покупатель видит форму с 14 контролируемыми категориями (без хранения свободного текста/ПДн), выбором версии CMS и явным согласием 152-ФЗ на **однократное** уведомление.
- Отписка в 1 клик: `GET /demand/unsubscribe/{token}` и RFC 8058 `POST /demand/unsubscribe/{token}` мгновенно удаляют подписку.
- Привязка к модулю (`seller_products.rs` + `seller_product.html`): автор указывает до 2 контролируемых тем спроса (при создании черновика поддерживается автоподсказка по названию).
- Фоновый диспетчер (`ops::dispatch_demand_watch_alerts`): атомарно захватывает подходящие подписки через `FOR UPDATE OF w SKIP LOCKED`, проставляет `notified_at = now()`, отправляет одно письмо с ссылкой на модуль и ссылкой отписки в 1 клик + одно уведомление в колокольчик (`user_notifications`), а `/seller/demand` показывает счётчики «Ждут релиза» и «Оповещены».

## 3. Гибкий конструктор комиссий 0% / 5% / 10% + «Привёл своего клиента 7%» (GR-05)

- Миграция `20261226000214_flexible_author_commissions.sql`: расширяет `author_launch_program` полями `promo_zero_scope` (по умолчанию `'per_module'`), `promo_zero_sales_limit` (`10`), `promo_zero_gmv_cap_kopecks` (`3000000` = 30 000 ₽), `promo_zero_days` (`180` дн. от первой публикации), `stage1_days` (`90`), `stage2_days` (`270`), `direct_traffic_fee_bps` (NULL наследует ставку площадки, по умолчанию 700 = 7%), `starts_on_first_publish`, `first_published_at`; добавляет `orders.seller_direct_ref_code`, `order_items.commission_reason`, `order_items.referral_payout_capped` и покрывающий индекс по `order_items (seller_id, module_id) INCLUDE (order_id, line_total_kopecks) WHERE refunded_by IS NULL AND commission_reason LIKE 'promo_zero_%' AND line_total_kopecks>0`.
- Реальный расчёт на чекауте (`cloud_checkout.rs`):
  - Атомарный `pg_try_advisory_xact_lock` по `(seller_id, module_id)` исключает превышение квоты 10 продаж / 30 000 ₽ при параллельных заказах.
  - Проверяет квоту 0% (10 продаж или 30 000 ₽ оборота на каждый модуль — что наступит раньше), прямой трафик автора 7% по умолчанию (cookie `miro_author_ref` из `?ref=author-<username>` или собственный промокод автора) и расписание `commission_schedules`, всегда выбирая самую выгодную ставку для автора (`author-tariffs.md` §2.1).
  - При `fee_bps < 1000` помечает `referral_payout_capped = true` (защита маржи площадки от −5% на нулевых заказах).
  - Миграция `20261226000199_sale_fee.sql` не тронута: при `0%` (`amount = 0`) чек ККТ на агентское вознаграждение автоматически не формируется.
- Конструктор в админке (`/admin/authors/program50` + `POST /admin/authors/program50/{id}/update`): пресеты («Старт каталога», «Миграция автора», «Классический 5%/10%») и ручная настройка всех параметров при подключении и редактировании существующего слота.
- Кабинет автора (`/seller/modules`): баннер активной программы, прогресс 0%-квоты по каждому модулю и готовая прямая ссылка `?ref=author-...` (по умолчанию 7%).
