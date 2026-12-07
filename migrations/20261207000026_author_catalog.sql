ALTER TABLE modules ADD COLUMN publisher_purchase_url text;
ALTER TABLE modules ADD COLUMN publisher_trial_url text;
ALTER TABLE modules ADD CONSTRAINT publisher_links_https CHECK (
    (publisher_purchase_url IS NULL OR publisher_purchase_url ~ '^https://[^/@]+/')
    AND (publisher_trial_url IS NULL OR publisher_trial_url ~ '^https://[^/@]+/')
);

INSERT INTO categories (slug,name_ru,sort_order) VALUES
    ('catalog-operations','Управление каталогом',15),
    ('customer-support','Чат и поддержка',16)
ON CONFLICT (slug) DO NOTHING;

INSERT INTO modules (
    seller_id,category_id,slug,title,short_summary,description_html,cover_url,gallery_media,
    is_free,price_kopecks,compatible_builds,compatible_php,protection_type,current_version,status,
    publisher_purchase_url,publisher_trial_url
)
SELECT u.id,c.id,v.slug,v.title,v.summary,v.description,'/static/products/' || v.slug || '.avif',
       v.gallery::jsonb,v.slug='easychat-opencart',v.price,
       v.builds,v.php,v.protection,v.version,'draft',v.purchase,v.trial
FROM users u CROSS JOIN (VALUES
('indexnow','seo-marketing','IndexNow для OpenCart',
 'Отправляйте новые и изменённые URL магазина поисковым системам, которые поддерживают IndexNow.',
 $$<h2>Сообщайте об изменениях автоматически</h2><p>Когда магазин добавляет или изменяет товар, категорию либо информационную страницу, модуль отправляет её URL через IndexNow. Такой сигнал помогает поисковику быстрее узнать об изменениях. Решение об обходе и включении в индекс остаётся за поисковой системой.</p><h3>Где пригодится</h3><ul><li>Обновляемые каталоги, где регулярно меняются доступность и ассортимент.</li><li>Витрины, которым надо сообщать о новых и удалённых адресах без ручной отправки.</li><li>Диагностика по журналу отправок.</li></ul>$$,
 '[{"type":"image","url":"/static/products/indexnow-install.avif","alt":"Установка IndexNow в списке расширений ocStore"}]',189900,ARRAY['oc21','oc23','oc30','ocstore21','ocstore23','ocstore30'],ARRAY[]::text[],
 'custom','2.2.2','https://liveopencart.ru/opencart-moduli-shablony/moduli/seo/indexnow-uvedomlenie-poiskovyih-sistem-o-novyih-url-adresah',NULL),
('google-indexing-api','seo-marketing','Google Indexing API для OpenCart',
 'Очередь и журнал отправки URL через Google Indexing API. Для поддерживаемых Google вакансий и прямых трансляций.',
 $$<h2>Контролируйте отправку URL в Google</h2><p>Модуль использует сервисный аккаунт Google и позволяет запускать отправку через планировщик. В журнале можно увидеть ответ API и диагностировать ошибки доступа или квоты.</p><h3>Каким страницам подходит</h3><p>Google разрешает Indexing API для страниц с разметкой <code>JobPosting</code> или <code>BroadcastEvent</code> внутри <code>VideoObject</code>. Для обычных товаров, категорий и статей используйте sitemap, внутренние ссылки и инструменты Search Console. Успешный ответ API подтверждает получение уведомления.</p>$$,
 '[{"type":"image","url":"/static/products/google-indexing-console.avif","alt":"Включение Indexing API в Google Cloud"}]',199000,ARRAY['oc21','oc23','oc30','ocstore21','ocstore23','ocstore30'],ARRAY['7.4'],
 'custom','1.8.3','https://liveopencart.ru/opencart-moduli-shablony/moduli/seo/google-indexing-api-1',NULL),
('strizh','auth-security','Стриж — быстрый вход для OpenCart',
 'Passkeys, вход через VK ID, Яндекс ID и другие провайдеры. Пробный режим Premium на 30 дней.',
 $$<h2>Быстрый вход в магазин</h2><p>Подключите вход через внешнего провайдера и предложите покупателям сохранить Passkey на совместимом устройстве. После привязки клиент может использовать системный способ подтверждения, например отпечаток пальца или Face ID. Биометрические данные остаются на устройстве.</p><h3>Как выбрать вариант</h3><ul><li><strong>Базовая лицензия</strong> — сценарии входа и Passkeys для одного магазина.</li><li><strong>Пробный Premium</strong> — 30 дней для проверки расширенных возможностей, включая сценарии уведомлений. Условия дальнейшей работы и тарифы указаны на сайте автора.</li></ul>$$,
 '[{"type":"image","url":"/static/products/strizh-admin.avif","alt":"Настройки модуля «Стриж» в OpenCart"},{"type":"embed","source_url":"https://rutube.ru/video/75f5a5e6972e38e261e7801e5b8466b8/"}]',
 490000,ARRAY['oc23','oc30','oc40','oc41','ocstore23','ocstore30'],ARRAY['5.6','7.0','7.1','7.2','7.3','7.4','8.0','8.1','8.2'],
 'domain_bound','4.0.236','https://liveopencart.ru/opencart-moduli-shablony/moduli/sotsialnyie-seti/modul-strij-byistryiy-vhod-cherez-yandeks-id-i-vk-id-dlya-opencart','https://opencarter.ru/'),
('strizh-lite','auth-security','Стриж Lite — Яндекс ID и VK ID',
 'Две кнопки входа, локальные настройки OpenCart и отдельная лицензия.',
 $$<h2>Вход через два провайдера</h2><p>Стриж Lite добавляет Яндекс ID и VK ID на страницы входа и регистрации OpenCart. При первом входе модуль сопоставляет подтверждённые контактные данные с существующим профилем. При неоднозначном совпадении вход останавливается.</p><h3>Что можно настроить</h3><p>Подключите нужных провайдеров, выберите позицию кнопок на каждой странице и проверьте внешний вид в админке. Лицензия привязана к рабочему домену и конкретной установке.</p>$$,
 '[{"type":"image","url":"/static/products/strizh-lite-admin.avif","alt":"Настройки Стриж Lite в тестовой установке OpenCart"}]',
 0,ARRAY['oc21','oc23','oc30','oc40','oc41','ocstore21','ocstore23','ocstore30'],ARRAY[]::text[],
 'domain_bound','1.1.0',NULL,NULL),
('sapsan','catalog-operations','Сапсан — массовый редактор товаров',
 'Отфильтруйте товары и измените цены, остатки или категории сразу для выбранной группы.',
 $$<h2>Изменяйте каталог группами</h2><p>«Сапсан» подходит для задач, где нужно обновить одинаковое поле у десятков карточек. Сначала отберите товары фильтром, проверьте выборку и только затем запускайте действие.</p><ul><li>Изменение цен для выбранной выборки.</li><li>Обновление остатков.</li><li>Перенос или добавление товаров в категории.</li></ul><p>Для операций с ценами и остатками начните с небольшой группы на копии магазина.</p>$$,
 '[{"type":"image","url":"/static/products/sapsan-categories.avif","alt":"Фильтр категорий Сапсана в OpenCart 4"}]',
 145000,ARRAY['oc23','oc30','oc40','oc41','ocstore23','ocstore30'],ARRAY[]::text[],
 'custom','2.2.0','https://liveopencart.ru/opencart-moduli-shablony/moduli/adminka/massovyiy-redaktor-indeksator-sapsan',NULL),
('shelf-manager','catalog-operations','Склад-Менеджер — адресное хранение',
 'Места хранения и увеличиваемые фотографии товаров прямо в каталоге и карточке заказа.',
 $$<h2>Собирайте заказ по адресам хранения</h2><p>Модуль добавляет в каталог столбец «Расположение». В нём можно записать склад, стеллаж, полку и ячейку. При включённом редактировании адрес меняется прямо из таблицы товаров.</p><h3>Проверяйте товар в заказе</h3><p>Карточка заказа показывает место хранения каждой позиции и миниатюру, которую можно увеличить. Это помогает различить похожие детали при сборке.</p>$$,
 '[{"type":"embed","source_url":"https://rutube.ru/video/43d850e0f75251c671f49e2fe03d1407/"}]',
 120000,ARRAY['oc30','ocstore30'],ARRAY['7.0','7.1','7.2','7.3','7.4'],
 'custom','1.0.1','https://liveopencart.ru/opencart-moduli-shablony/moduli/adminka/sklad-menedjer-uluchshennoe-adresnoe-hranenie',NULL),
('easychat-opencart','customer-support','EasyChat для OpenCart',
 'Виджет на витрине, панель оператора и ответы с Android. Дистрибутив и бесплатный старт доступны сразу.',
 $$<h2>Принимайте вопросы с витрины</h2><p>EasyChat устанавливается рядом с магазином. Покупатель пишет через виджет, оператор отвечает из браузера или приложения для Android. Данные переписки хранятся на вашем сервере.</p><h3>Бесплатный старт</h3><p>Оба архива доступны сразу. Бесплатный старт включает 300 push-уведомлений оператора. При необходимости постоянной работы FCM, WebPush и SMS условия лицензии указаны <a href="https://easychat24.ru/">на сайте EasyChat</a>.</p>$$,
 '[{"type":"image","url":"/static/products/easychat-install.avif","alt":"Запуск EasyChat из панели OpenCart"}]',
 0,ARRAY['oc23','oc30','oc40','oc41'],ARRAY['7.4','8.0','8.1','8.2','8.3','8.4'],
 'none','1.19.0',NULL,NULL)
) AS v(slug,category,title,summary,description,gallery,price,builds,php,protection,version,purchase,trial)
JOIN categories c ON c.slug=v.category WHERE u.username='alfa_it'
ON CONFLICT (slug) DO NOTHING;

INSERT INTO module_docs_pages (module_id,slug,title,content_html,sort_order)
SELECT m.id,v.page,v.title,v.body,v.position
FROM (VALUES
('indexnow','start','Подключение IndexNow',10,
 $$<h2>Установка</h2><ol><li>На OpenCart или ocStore 2.1 используйте отдельный архив 1.6. На ветках 2.3 и 3.x выбирайте установщик 2.2.2.</li><li>Сделайте резервную копию. Загрузите ZIP через установщик расширений и обновите модификаторы при необходимости.</li><li>Откройте настройки IndexNow, выберите обслуживаемую витрину и сохраните ключ.</li></ol><h2>Проверка ключа</h2><p>Проверьте, что URL файла подтверждения открывается по HTTPS на том же домене и отдаёт нужное значение без входа. Для мультимагазина проверяйте каждый домен отдельно.</p><img src="/static/products/indexnow-install.avif" alt="Установка IndexNow в списке расширений ocStore">$$),
('indexnow','verify','Первое уведомление и журнал',20,
 $$<h2>Пробная отправка</h2><p>Выберите один открытый канонический URL и запустите отправку. В журнале сверьте хост, адрес файла ключа и ответ API. Затем измените один товар и проверьте автоматическую отправку.</p><dl><dt>403 или 422</dt><dd>Проверьте владение хостом и совпадение ключа. Убедитесь, что страницы и файл ключа расположены на ожидаемом домене.</dd><dt>429</dt><dd>Проверьте, не запускается ли одна и та же очередь несколькими задачами. Повторите после паузы.</dd></dl><p>Доступность страницы и статус в индексе проверяйте отдельно в инструментах поисковика.</p>$$),
('google-indexing-api','eligibility','Поддерживаемые страницы и ограничения Google',10,
 $$<h2>Проверьте тип страницы</h2><p>Google поддерживает вакансии с <code>JobPosting</code> и прямые трансляции с <code>BroadcastEvent</code> внутри <code>VideoObject</code>. Для обычных товаров пользуйтесь sitemap, Search Console и доступными для обхода ссылками. <a href="https://developers.google.com/search/apis/indexing-api/v3/quickstart?hl=ru">Руководство Google</a>.</p>$$),
('google-indexing-api','configuration','Сервисный аккаунт и первая отправка',20,
 $$<h2>Доступ Google</h2><ol><li>Включите Indexing API в проекте Google Cloud и создайте отдельный сервисный аккаунт.</li><li>Добавьте сервисный аккаунт к подтверждённому ресурсу Search Console с правами, указанными Google.</li><li>Сохраните файл учётных данных через настройки модуля. Ограничьте доступ к файлу и не храните его в каталоге публичной раздачи.</li><li>Отправьте контрольную страницу поддерживаемого типа и сверьте код ответа и адрес в журнале.</li></ol><h2>Планировщик</h2><p>Скопируйте команду cron из настроек модуля. Токен в ссылке даёт право запустить задачу. Храните его как пароль. При 403 проверьте владельца ресурса, при 429 — квоту и частоту запусков.</p><img src="/static/products/google-indexing-console.avif" alt="Включение Indexing API в Google Cloud">$$),
('strizh','start','Установка и выбор способа входа',10,
 $$<h2>Выберите архив</h2><p>Для OpenCart 2.3 и 3.x используйте пакет своей линии. Для 4.x используйте отдельный дистрибутив OpenCart 4. Сохраните резервную копию, установите расширение и откройте настройки с тестового домена.</p><h2>Настройте один способ</h2><ol><li>Включите один способ входа в одной витрине.</li><li>Добавьте ровно тот callback, который показывает модуль, в кабинет провайдера.</li><li>Проверьте вход нового покупателя и вход с уже привязанным аккаунтом. Оставьте штатную форму как резерв на время проверки.</li></ol>$$),
('strizh','passkeys','Passkeys и проверка на реальных устройствах',20,
 $$<p>Проверьте основной HTTPS-домен. Войдите в тестовую учётную запись и добавьте Passkey на устройстве с блокировкой экрана. Выйдите, заново войдите и проверьте, что избранное и корзина относятся к исходному профилю. Отдельно проверьте нативное восстановление доступа.</p><h2>Если вход не предлагается</h2><p>Проверьте HTTPS, домен витрины, браузер и наличие системного способа подтверждения. Не переносите Passkeys между разными доменами перенаправлением.</p><h2>Видео по настройке</h2><ul><li><a href="https://rutube.ru/video/ac327d616108fbe1620d4177265d323a/">Вход через MAX</a></li><li><a href="https://rutube.ru/video/adb5c5d1de69569159d908479367db76/">Вход по SMS и Android Gateway</a></li><li><a href="https://rutube.ru/video/c310d2619878595c43ed58cee87feff2/">Базовая установка. Интерфейс ранней версии</a></li></ul>$$),
('strizh','trial','30 дней Premium и базовая лицензия',30,
 $$<p>Откройте <a href="https://opencarter.ru/">сайт «Стриж»</a> и выберите скачивание пробной версии. После установки проверьте состояние доступа в модуле и протестируйте нужные сценарии на своей витрине.</p><p>До завершения пробного периода оцените доступность необходимых функций для выбранного тарифа. Для постоянных базовых способов входа предусмотрена отдельная бессрочная лицензия. Условия переключения и продления описаны в <a href="https://opencarter.ru/legal/offer">оферте автора</a>.</p>$$),
('strizh-lite','start','Установка Стриж Lite',10,
 $$<h2>Подходящий пакет</h2><p>Для 2.1, 2.3–3.x и 4.x используются разные ZIP-архивы. Для OpenCart 4 сохраните имя <code>strizh_lite.ocmod.zip</code>. Включите модуль и проверьте активацию рабочего домена. При переносе потребуется подтверждение нового домена.</p><img src="/static/products/strizh-lite-admin.avif" alt="Настройки Стриж Lite в тестовой установке OpenCart">$$),
('strizh-lite','providers','Настройка Яндекс ID и VK ID',20,
 $$<ol><li>Откройте настройки Яндекс ID или VK ID в модуле. Создайте приложение для нужной витрины.</li><li>Скопируйте адрес возврата из настроек, сохранив путь и HTTPS. Для VK ID его путь связан с модулем и не содержит параметров.</li><li>Добавьте идентификатор и секрет приложения, выберите позицию кнопки и проверьте вход в чистом профиле браузера.</li></ol><p>Если подтверждённый телефон и почта указывают на разные аккаунты, сначала разберите дубли в OpenCart. Проверьте также штатное восстановление доступа.</p>$$),
('sapsan','start','Установка и первый отбор товаров',10,
 $$<p>Сделайте резервную копию базы. На OpenCart 2.3 и 3.x используйте пакет <code>Sapsan-OC23-OC3-v2.2.0.ocmod.zip</code>. Для 4.x используйте <code>sapsan.ocmod.zip</code> через установщик OpenCart 4 и затем включите модуль.</p><ol><li>Откройте массовый редактор и задайте одну категорию или другой доступный фильтр.</li><li>Сверьте число найденных товаров и проконтролируйте выборку по артикулу.</li><li>Выполните первую пробу на одном товаре и проверьте результат в каталоге.</li></ol><img src="/static/products/sapsan-categories.avif" alt="Фильтр по категориям в OpenCart 4">$$),
('sapsan','bulk-changes','Изменение цен, остатков и категорий',20,
 $$<h2>Цены и остатки</h2><p>Проверьте выбранное поле, единицы и знак изменения. Процент и фиксированная величина дают разные результаты. Перед применением к большому списку запишите текущие значения тестовой выборки.</p><h2>Категории</h2><p>Уточните, нужно добавить товары в категорию или заменить их привязки. После операции откройте витрину и проверьте повторно выбранные позиции. При неверной массовой операции остановите дальнейшие изменения и используйте подготовленную копию базы.</p>$$),
('shelf-manager','locations','Адреса хранения',10,
 $$<p>Установите предназначенный для OpenCart 3 пакет. Найдите настройку редактируемости столбца «Расположение» в модуле и включите её только для сотрудников, которые поддерживают адреса актуальными.</p><p>Договоритесь о единой записи, например <code>Склад 1 / Стеллаж 04 / Полка 2 / Ячейка B</code>. Подпишите ячейки тем же образом и проверьте несколько соседних позиций.</p>$$),
('shelf-manager','picking','Сборка заказа и миниатюры',20,
 $$<p>Откройте заказ и найдите адрес в списке товаров. Начинайте сборку с последовательного обхода стеллажей. Когда похожие позиции отличаются маркировкой, нажмите на миниатюру и сверяйте товар с артикулом.</p><p>Если адрес пуст, внесите его из каталога и повторно откройте заказ. Проверьте результат на учётной записи сотрудника склада.</p>$$),
('easychat-opencart','start','Установка EasyChat для OpenCart',10,
 $$<h2>Установщик для вашей ветки</h2><p>Для OpenCart 2.3 и 3.x скачайте общий OCMOD, для OpenCart 4 — отдельный <code>easychat.ocmod.zip</code>. Нужно PHP 7.4 или новее в пределах совместимости вашей CMS.</p><ol><li>Сделайте резервную копию, загрузите ZIP через установщик расширений и включите модуль.</li><li>Откройте EasyChat в админке и настройте постоянный пароль, если он требуется.</li><li>В разделе планировщика скопируйте команду для вашей CMS. Настройте запуск раз в минуту и проверьте его без посетителей.</li></ol><img src="/static/products/easychat-install.avif" alt="EasyChat в панели OpenCart">$$),
('easychat-opencart','operators','Подключение оператора и проверка уведомлений',20,
 $$<p>Откройте EasyChat в админке и подключите Android-приложение оператора по QR. С другого браузера отправьте сообщение через виджет, ответьте из приложения и проверьте доставку в обе стороны.</p><p>Если сообщение видно в кабинете, а push не приходит, проверьте разрешения Android, состояние соединения и планировщик на сервере. Лимиты и цены указаны <a href="https://easychat24.ru/#pricing">на сайте EasyChat</a>. <a href="https://docs.easychat24.ru/docs/platforms/opencart/">Руководство по установке и обновлению</a>.</p>$$)
) AS v(slug,page,title,position,body) JOIN modules m ON m.slug=v.slug
JOIN users u ON u.id=m.seller_id AND u.username='alfa_it'
ON CONFLICT (module_id,slug) DO NOTHING;

INSERT INTO module_volume_discounts(module_id,min_qty,discount_percent)
SELECT m.id,v.qty,v.discount FROM modules m CROSS JOIN (VALUES (2,5),(5,8)) v(qty,discount)
WHERE m.slug='strizh' AND EXISTS (SELECT 1 FROM users u WHERE u.id=m.seller_id AND u.username='alfa_it')
ON CONFLICT (module_id,min_qty) DO NOTHING;

INSERT INTO module_timed_discounts(module_id,fixed_unit_kopecks,active_period)
SELECT m.id,v.price,tstzrange(now(),NULL,'[)') FROM modules m
JOIN (VALUES ('sapsan',65000),('shelf-manager',100000)) v(slug,price) ON m.slug=v.slug
JOIN users u ON u.id=m.seller_id AND u.username='alfa_it'
ON CONFLICT DO NOTHING;
