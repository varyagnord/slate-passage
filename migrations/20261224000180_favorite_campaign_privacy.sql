CREATE FUNCTION clear_anonymized_campaigns() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM favorite_campaign WHERE seller_id=NEW.id;
 RETURN NEW;
END $$;
CREATE INDEX favorite_campaign_owner ON favorite_campaign(seller_id,module_id);
CREATE TRIGGER clear_anonymized_campaigns AFTER UPDATE OF is_anonymized ON users
 FOR EACH ROW WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
 EXECUTE FUNCTION clear_anonymized_campaigns();
