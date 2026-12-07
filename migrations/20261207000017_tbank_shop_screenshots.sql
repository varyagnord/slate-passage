UPDATE module_docs_pages d
SET content_html = replace(d.content_html, v.before_heading, v.figure || v.before_heading), updated_at = now()
FROM modules m, (VALUES
    ('terminal', '<h2>Рабочий терминал</h2>',
        '<figure><img src="/static/products/tbank-parts-connection.avif" alt="Вкладка Подключение, тестовый TerminalKey и кнопка проверки в админке магазина запчастей"><figcaption>Подключение в копии zapasnye-chasti.ru. Указан демонстрационный терминал, пароль и адрес уведомлений скрыты.</figcaption></figure>'),
    ('holds', '<h2>Двухстадийная схема</h2>',
        '<figure><img src="/static/products/tbank-parts-statuses.avif" alt="Таблица настройки статусов заказа после оплаты, холда и возврата"><figcaption>Сопоставление статусов в копии zapasnye-chasti.ru с тестовыми настройками.</figcaption></figure>'),
    ('receipts', '<h2>Предоплата и закрывающий чек</h2>',
        '<figure><img src="/static/products/tbank-parts-fiscal.avif" alt="Настройки передачи чеков, налогов и реквизитов отправителя в OpenCart"><figcaption>Вкладка 54-ФЗ и Чеки в копии zapasnye-chasti.ru с тестовыми настройками.</figcaption></figure>')
) AS v(slug,before_heading,figure)
WHERE m.slug='tbank-acquiring' AND d.module_id=m.id AND d.slug=v.slug
  AND strpos(d.content_html,v.before_heading)>0 AND strpos(d.content_html,v.figure)=0;
