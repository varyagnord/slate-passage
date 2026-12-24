ALTER TABLE customer_favorites ADD COLUMN watch_id uuid;
UPDATE customer_favorites SET watch_id=gen_random_uuid() WHERE watches<>'{}';
