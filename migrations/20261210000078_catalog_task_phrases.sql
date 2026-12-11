INSERT INTO catalog_search_phrases (module_id, phrase)
SELECT module.id, catalog_search_text(phrase)
FROM (VALUES
    ('tbank-acquiring', ARRAY['чек 54 фз', 'чеки 54 фз', 'онлайн касса тбанк', 'возврат по сбп']),
    ('easychat-opencart', ARRAY['чат с покупателями', 'чат с клиентами', 'чат на своем сервере', 'customer support chat', 'self hosted chat']),
    ('indexnow', ARRAY['индексация bing', 'отправить url в bing', 'уведомить bing', 'bing indexing']),
    ('sapsan', ARRAY['массовое изменение цен', 'массовое обновление цен', 'изменить цену у нескольких товаров', 'bulk price edit']),
    ('strizh', ARRAY['вход по passkey', 'вход по ключу доступа', 'авторизация вк', 'passkey login'])
) AS tasks(slug, phrases)
JOIN modules module ON module.slug = tasks.slug
CROSS JOIN LATERAL unnest(tasks.phrases) AS terms(phrase)
ON CONFLICT DO NOTHING;
