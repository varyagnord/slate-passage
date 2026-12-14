-- Only a newly encoded, square thumbnail is kept. The original never enters storage.
CREATE TABLE profile_photos (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    public_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    content bytea NOT NULL CHECK(octet_length(content) BETWEEN 1 AND 262144),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(user_id,public_id)
);
ALTER TABLE users ADD COLUMN photo_id uuid,
 ADD CONSTRAINT user_owns_photo FOREIGN KEY(id,photo_id) REFERENCES profile_photos(user_id,public_id)
 DEFERRABLE INITIALLY DEFERRED;
CREATE FUNCTION remove_anonymous_photo() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.is_anonymized THEN
    NEW.photo_id=NULL;
    DELETE FROM profile_photos WHERE user_id=NEW.id;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER anonymous_photo BEFORE UPDATE OF is_anonymized ON users
 FOR EACH ROW EXECUTE FUNCTION remove_anonymous_photo();
