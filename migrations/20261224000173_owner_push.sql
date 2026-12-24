-- Only a neutral alert may appear on the owner's lock screen.
CREATE FUNCTION owner_push_notice() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO web_push_outbox(id,subscription_id,user_id,category,title,body,url,tag)
 SELECT uuidv7(),s.id,s.user_id,'system','Мир OpenCart','Новое событие в кабинете владельца',
        '/admin/payouts','owner-'||NEW.id
 FROM web_push_subscriptions s WHERE s.user_id='019af100-0000-7000-8000-000000000001' AND s.revoked_at IS NULL;
 RETURN NEW;
END $$;
CREATE TRIGGER owner_push_notice AFTER INSERT ON payout_owner_notices FOR EACH ROW EXECUTE FUNCTION owner_push_notice();
