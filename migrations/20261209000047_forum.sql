ALTER TABLE forum_topics ADD COLUMN hidden boolean NOT NULL DEFAULT false,
    ADD COLUMN locked boolean NOT NULL DEFAULT false,
    ADD COLUMN submission uuid,
    ADD COLUMN search_doc tsvector GENERATED ALWAYS AS
        (setweight(to_tsvector('simple',title),'A') || to_tsvector('simple',regexp_replace(body_html,'<[^>]*>',' ','g'))) STORED,
    ADD UNIQUE(author_id,submission);
ALTER TABLE forum_posts ADD COLUMN hidden boolean NOT NULL DEFAULT false,
    ADD COLUMN submission uuid, ADD UNIQUE(author_id,submission),
    ADD COLUMN search_doc tsvector GENERATED ALWAYS AS
        (to_tsvector('simple',regexp_replace(body_html,'<[^>]*>',' ','g'))) STORED;
CREATE INDEX forum_topics_search ON forum_topics USING gin(search_doc) WHERE NOT hidden;
CREATE INDEX forum_posts_search ON forum_posts USING gin(search_doc) WHERE NOT hidden;
CREATE INDEX forum_topics_feed ON forum_topics(category_id,is_pinned DESC,last_post_at DESC,id DESC) WHERE NOT hidden;
CREATE INDEX forum_posts_page ON forum_posts(topic_id,created_at,id) WHERE NOT hidden;
CREATE INDEX forum_topics_rate ON forum_topics(author_id,created_at);
CREATE INDEX forum_posts_rate ON forum_posts(author_id,created_at);
-- Preserve the earliest solution if legacy data has several per topic.
WITH ranked AS (SELECT id,row_number() OVER(PARTITION BY topic_id ORDER BY created_at,id) AS pos FROM forum_posts WHERE is_solution)
UPDATE forum_posts SET is_solution=false FROM ranked WHERE forum_posts.id=ranked.id AND pos>1;
CREATE UNIQUE INDEX forum_one_solution ON forum_posts(topic_id) WHERE is_solution AND NOT hidden;
CREATE TABLE forum_reports (
 id uuid PRIMARY KEY DEFAULT uuidv7(), reporter uuid NOT NULL REFERENCES users(id),
 topic_id uuid NOT NULL REFERENCES forum_topics(id), post_id uuid REFERENCES forum_posts(id),
 reason text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), resolved boolean NOT NULL DEFAULT false,
 UNIQUE NULLS NOT DISTINCT(reporter,topic_id,post_id)
);
CREATE INDEX forum_reports_queue ON forum_reports(created_at) WHERE NOT resolved;
CREATE TABLE forum_moderation (
 id uuid PRIMARY KEY DEFAULT uuidv7(), actor uuid NOT NULL REFERENCES users(id),
 action text NOT NULL, target uuid NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO forum_categories(slug,title,description,sort_order) VALUES
 ('opencart-23','OpenCart 2.3 и миграция','Поддержка старых магазинов и переход на новую версию',5),
 ('themes-ux','Шаблоны и интерфейс','Темы оформления, вёрстка и удобство покупки',6),
 ('troubleshooting','Ошибки и логи','Диагностика, сообщения об ошибках и разбор журналов',7)
 ON CONFLICT(slug) DO NOTHING;
INSERT INTO forum_topics(category_id,author_id,module_id,slug,title,body_html)
SELECT c.id,u.id,m.id,x.slug,x.title,x.html FROM (VALUES
 ('troubleshooting','','diagnostics','Как собрать диагностику ошибки OpenCart',
 '<p>Начните с версии OpenCart или ocStore, версии PHP и названия модуля. Опишите, что вы нажали, чего ожидали и что увидели. Повторяется ли ошибка на стандартной теме?</p><p>Приложите несколько строк журнала за момент ошибки. Перед публикацией уберите ключи, пароли, данные покупателей и адреса закрытых панелей. Код удобно отделить тройными обратными кавычками.</p><p>Какая деталь однажды помогла вам найти причину? Поделитесь в ответах.</p>'),
 ('payments-law','tbank-acquiring','tbank-test-payment','Тестовая оплата Т-Банка: что проверить в магазине',
 '<p>Сверьте версию архива с версией магазина, включите тестовый режим и проверьте настройки терминала по инструкции к модулю. Проведите тестовый заказ и сравните его статус в магазине и в кабинете терминала.</p><p>Если статус расходится, укажите версию модуля, способ оплаты и на каком шаге остановилось обновление. Реквизиты терминала и данные карты оставьте у себя.</p>'),
 ('ocstore-3','easychat-opencart','easychat-feedback','EasyChat для OpenCart: вопросы по подключению виджета',
 '<p>Если чат не появился на витрине, укажите версию магазина и тему оформления. Откройте страницу как покупатель и проверьте, отличается ли результат на телефоне и компьютере.</p><p>В ответе напишите, видна ли кнопка чата, открывается ли окно и приходит ли тестовое сообщение оператору. Этого уже достаточно, чтобы понять, с какого шага начать.</p>')
) x(category,module,slug,title,html) JOIN forum_categories c ON c.slug=x.category
JOIN users u ON u.username='alfa_it' LEFT JOIN modules m ON m.slug=x.module
ON CONFLICT(slug) DO NOTHING;
CREATE OR REPLACE VIEW public_locale_sources AS
    SELECT false AS on_docs, '/module/'||m.slug AS path, 'ru'::text AS source_lang,
           jsonb_build_object('title',m.title,'summary',m.short_summary,'html',m.description_html) AS content
    FROM modules m WHERE m.status='published' AND NOT m.is_demo
    UNION ALL
    SELECT false,'/catalog/'||c.slug,'ru',jsonb_build_object('title',c.name_ru,'summary',c.description)
    FROM categories c WHERE c.published AND EXISTS (
        SELECT 1 FROM modules m WHERE m.status='published' AND NOT m.is_demo AND
        (m.category_id=c.id OR EXISTS (SELECT 1 FROM module_extra_categories x WHERE x.module_id=m.id AND x.category_id=c.id)))
    UNION ALL
    SELECT false,'/blog/'||p.slug,p.source_lang,
           jsonb_build_object('title',t.title,'summary',t.excerpt,'html',t.content_html)
    FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
    WHERE p.is_published AND p.published_at<=now()
    UNION ALL
    SELECT false,'/news/'||n.slug,'ru',jsonb_build_object('title',n.title,'summary',n.excerpt,'html',n.content_html)
    FROM site_news n WHERE n.published_at<=now()
    UNION ALL
    SELECT true,'/'||m.slug||'/'||d.slug,'ru',
           jsonb_build_object('title',d.title,'html',d.content_html)
    FROM modules m JOIN module_docs_pages d ON d.module_id=m.id
    WHERE m.status='published' AND d.is_published AND NOT m.is_demo
    UNION ALL SELECT false,'/forum/'||c.slug,'ru',jsonb_build_object('title',c.title,'summary',c.description)
    FROM forum_categories c
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug,t.source_lang,jsonb_build_object('title',t.title,'html',t.body_html)
    FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id WHERE NOT t.hidden
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug||'#post-'||p.id,p.source_lang,jsonb_build_object('title',t.title,'html',p.body_html)
    FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id JOIN forum_categories c ON c.id=t.category_id WHERE NOT p.hidden AND NOT t.hidden;
