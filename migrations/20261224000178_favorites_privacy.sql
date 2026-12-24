CREATE FUNCTION clear_anonymized_favorites() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM favorite_collections WHERE user_id = NEW.id;
    DELETE FROM customer_favorites WHERE user_id = NEW.id;
    DELETE FROM reading_list WHERE user_id = NEW.id;
    RETURN NEW;
END $$;
CREATE TRIGGER clear_anonymized_favorites
    AFTER UPDATE OF is_anonymized ON users
    FOR EACH ROW WHEN (NEW.is_anonymized AND NOT OLD.is_anonymized)
    EXECUTE FUNCTION clear_anonymized_favorites();
