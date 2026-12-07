ALTER TABLE categories
    ADD COLUMN description text NOT NULL DEFAULT '',
    ADD COLUMN published boolean NOT NULL DEFAULT true,
    ADD COLUMN show_in_menu boolean NOT NULL DEFAULT false;

CREATE TABLE module_extra_categories (
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    category_id uuid NOT NULL REFERENCES categories(id),
    PRIMARY KEY (module_id,category_id)
);
CREATE INDEX module_extra_categories_by_category ON module_extra_categories(category_id,module_id);
CREATE INDEX modules_primary_category ON modules(category_id) WHERE status='published';

CREATE TABLE category_slug_redirects (
    slug text PRIMARY KEY,
    category_id uuid NOT NULL REFERENCES categories(id) ON DELETE CASCADE
);

UPDATE categories c SET name_ru=v.label,description=v.intro,show_in_menu=true
FROM (VALUES
 ('seo-marketing','Поиск и индексация','Расширения для отправки обновлений каталога в поисковые системы и проверки статуса индексации.'),
 ('payments-54fz','Оплата и 54-ФЗ','Интернет-эквайринг, оплата на витрине, возвраты и кассовые чеки в OpenCart и ocStore.'),
 ('auth-security','Вход и безопасность','Вход через ID-провайдеров и Passkeys, регистрация и защита учётных записей покупателей.'),
 ('catalog-operations','Управление каталогом','Инструменты для массового редактирования цен, остатков и категорий магазина.'),
 ('customer-support','Чат и поддержка','Чаты для витрины OpenCart, рабочее место оператора и уведомления о новых сообщениях.')
) v(slug,label,intro) WHERE c.slug=v.slug;

ALTER TABLE modules ADD COLUMN checkout_ready boolean NOT NULL DEFAULT false;

UPDATE modules SET publisher_purchase_url=NULL,publisher_trial_url=NULL
WHERE publisher_purchase_url IS NOT NULL OR publisher_trial_url IS NOT NULL;

UPDATE module_docs_pages d
SET content_html=replace(replace(d.content_html,
   '<a href="https://opencarter.ru/">сайт «Стриж»</a> и выберите скачивание пробной версии',
   '<a href="https://miropencart.ru/module/strizh">карточку «Стрижа»</a> и проверьте доступность пробной версии'),
   '<a href="https://easychat24.ru/#pricing">на сайте EasyChat</a>','в кабинете EasyChat')
FROM modules m WHERE m.id=d.module_id AND m.slug IN ('strizh','easychat-opencart');

UPDATE modules SET description_html=replace(description_html,'<a href="https://easychat24.ru/">на сайте EasyChat</a>','в кабинете EasyChat')
WHERE slug='easychat-opencart';
