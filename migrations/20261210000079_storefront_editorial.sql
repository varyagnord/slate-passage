CREATE TABLE IF NOT EXISTS module_editorial (
    module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
    lang text NOT NULL,
    search_title text NOT NULL DEFAULT '' CHECK (char_length(search_title) <= 160),
    search_description text NOT NULL DEFAULT '' CHECK (char_length(search_description) <= 400),
    faq jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(faq) = 'array'),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (module_id, lang)
);

UPDATE modules SET is_featured=true
WHERE status='published' AND slug IN ('easychat-opencart','tbank-acquiring','strizh')
  AND NOT EXISTS (SELECT 1 FROM modules WHERE status='published' AND is_featured);

INSERT INTO module_editorial(module_id,lang,search_title,search_description,faq)
SELECT m.id, copy.lang, copy.title, copy.description, copy.faq::jsonb
FROM (VALUES
 ('easychat-opencart','ru','EasyChat — чат с покупателями для OpenCart на вашем сервере',
  'Добавьте чат на витрину OpenCart и отвечайте из панели оператора или с Android. Выберите бесплатный установщик для своей версии магазина.',
  $$[["Где работает чат?","Виджет подключается к вашему экземпляру EasyChat. В инструкции есть проверка адреса сервера и первого сообщения."],["Какой файл скачать?","Для OpenCart 2.3–3.x и OpenCart 4.x есть отдельные архивы. Возьмите файл для вашей ветки из раздела скачивания."],["Доступен ли бесплатный старт?","Да. Установщики доступны в карточке. Действующие условия сервиса и размещения уточняйте в документации."],["Как проверить, что сообщения доходят?","Откройте витрину в приватном окне, отправьте тестовое сообщение и ответьте на него из панели оператора."]]$$),
 ('tbank-acquiring','ru','Эквайринг Т‑Банка для OpenCart — карты, СБП, T‑Pay и чеки',
  'Подключите оплату картами, СБП и T‑Pay в OpenCart или ocStore. Проверьте DEMO, статусы заказа, частичные возвраты и настройки чеков 54‑ФЗ.',
  $$[["С чего начать проверку СБП?","Настройте тестовый терминал на копии магазина. Проведите заказ с оплатой СБП и проверьте статус в OpenCart после подтверждения банка."],["Выдаёт ли модуль чек сам?","Модуль передаёт фискальные данные в выбранном сценарии. Проверьте подключение кассы, настройки терминала и результат выдачи чека."],["Можно ли вернуть только часть заказа?","В поддерживаемых сценариях можно выбрать позиции для возврата. Проверьте остаток суммы и фискальные параметры по инструкции."],["Что нужно для активации?","Проверьте совместимость сборки и PHP. Для работы используется терминал Т‑Банка и предусмотренная условиями лицензии активация магазина."]]$$),
 ('strizh','ru','Стриж — вход через Яндекс ID, VK ID и Passkeys для OpenCart',
  'Настройте быстрый вход для покупателей OpenCart и ocStore. Проверьте Passkeys, VK ID и Яндекс ID на тестовом домене. Есть пробный режим Premium.',
  $$[["С какого способа входа начать?","Сначала проверьте одного провайдера на тестовом домене. Убедитесь, что после входа магазин открывает нужный кабинет."],["Что потребуется для Passkeys?","Рабочий HTTPS, поддерживаемые браузер и устройство. Зарегистрируйте ключ на том домене, где покупатель будет входить."],["Нужен ли запасной способ входа?","Да. Проверьте, как покупатель войдёт на другом устройстве или при потере ключа."],["Как проверить подключение до запуска?","В документации есть сценарий первого входа и повторной авторизации. Условия пробного режима указаны отдельно."]]$$),
 ('indexnow','ru','IndexNow для OpenCart и ocStore — уведомления Bing и Яндекса',
  'Уведомляйте поисковики об изменениях URL OpenCart. Проверьте ключ домена и ответы IndexNow в журнале. Задача модуля — отправка уведомлений.',
  $$[["Когда отправлять URL?","Когда страница появилась, существенно изменилась или была удалена."],["Означает ли успешный ответ попадание в индекс?","Ответ подтверждает приём уведомления. Проверяйте фактическое состояние URL отдельно в панели поисковой системы."],["Что проверить при ошибке ключа?","Файл ключа должен открываться по HTTPS с нужного домена без авторизации. Отдельно проверяйте каждый домен мультимагазина."],["Нужен ли модуль для метатегов?","У этого расширения отдельная задача — отправлять URL и показывать ответы. За метаданные и карту сайта отвечают соответствующие инструменты магазина."]]$$),
 ('google-indexing-api','ru','Google Indexing API для OpenCart — очередь URL и журнал отправки',
  'Управляйте отправкой поддерживаемых страниц в Google Indexing API. Проверьте квоту, права учётной записи и статус выполнения каждого запроса.',
  $$[["Подходит ли API для обычных товаров?","Google разрешает отправлять через Indexing API страницы вакансий и подходящие прямые трансляции. Для стандартного каталога используйте sitemap, обычные ссылки и Search Console."],["Что показывает журнал?","Результат попытки отправить URL и ответ API. Фактическое присутствие в индексе проверяется отдельно."],["Что проверить при 403?","Права сервисного аккаунта на ресурс, активность API проекта и соответствие URL подтверждённому сайту."],["Чем этот модуль отличается от IndexNow?","Это отдельный API Google со своими типами страниц и квотами. IndexNow работает по другому протоколу."]]$$),
 ('sapsan','ru','Сапсан — массовое изменение цен и остатков в OpenCart',
  'Выберите группу товаров по фильтрам и измените цены, остатки или привязку к категориям. Есть сборки для OpenCart и совместимых версий ocStore.',
  $$[["Как начать безопасно?","Сделайте резервную копию. Сначала проверьте операцию на тестовой копии и небольшой выборке товаров."],["Какие поля можно изменить?","Модуль работает с ценами, остатками и категориями. Выбирайте операцию только после проверки отобранных товаров."],["Как не затронуть лишние товары?","Проверьте фильтры, количество результатов и несколько пограничных примеров до запуска."],["Как вернуться к прежним данным?","Сохраните исходные значения или резервную копию до массового изменения. План восстановления проверьте на копии магазина."]]$$),
 ('easychat-opencart','en','EasyChat for OpenCart — self-hosted storefront chat','Add a customer chat widget to OpenCart and reply from the operator console or Android. Choose the free installer for your OpenCart version.','[]'),
 ('tbank-acquiring','en','T-Bank acquiring for OpenCart — cards, SBP, T-Pay and receipts','Configure T-Bank payments for OpenCart or ocStore. Find the test terminal, payment status, refund and receipt setup in the documentation.','[]'),
 ('strizh','en','Strizh for OpenCart — social sign-in and Passkeys','Set up VK ID, Yandex ID and Passkeys for OpenCart and ocStore. Check supported versions and test account sign-in before deployment.','[]'),
 ('indexnow','en','IndexNow for OpenCart and ocStore — URL change notifications','Send changed OpenCart URLs to participating search engines. Verify the host key and review responses in the notification log.','[]'),
 ('google-indexing-api','en','Google Indexing API for OpenCart — URL queue and request log','Review the queue, quotas and API responses for supported job posting and livestream pages on OpenCart.','[]'),
 ('sapsan','en','Sapsan for OpenCart — bulk price and stock changes','Filter a group of OpenCart products and update prices, stock or category assignments. Check platform compatibility before installation.','[]')
) AS copy(slug,lang,title,description,faq)
JOIN modules m ON m.slug=copy.slug
ON CONFLICT DO NOTHING;
