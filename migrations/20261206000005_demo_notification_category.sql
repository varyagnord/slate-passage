INSERT INTO categories (slug, name_ru, translations, sort_order)
VALUES ('notifications', 'Уведомления и коммуникации', '{"en":"Notifications and messaging"}', 5)
ON CONFLICT (slug) DO NOTHING;

UPDATE modules AS m
SET category_id = c.id
FROM categories AS c
WHERE c.slug = 'notifications'
  AND m.id = '019af200-0000-7000-8000-000000000004'::uuid
  AND m.slug = 'lastochka-notify-free'
  AND m.is_demo;
