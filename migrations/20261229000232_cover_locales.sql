ALTER TABLE oss_cards ADD COLUMN cover_layout jsonb;
CREATE TABLE cover_settings (
 singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
 enabled boolean NOT NULL DEFAULT true, quality int NOT NULL DEFAULT 80 CHECK(quality BETWEEN 60 AND 95),
 brand text NOT NULL DEFAULT 'Мир OpenCart', social boolean NOT NULL DEFAULT true,
 square boolean NOT NULL DEFAULT false, portrait boolean NOT NULL DEFAULT false,
 prompt text NOT NULL DEFAULT 'Сохрани название продукта, смысл и цифры. Используй естественную короткую формулировку для владельца магазина.'
);
INSERT INTO cover_settings DEFAULT VALUES;
CREATE TABLE cover_recipes (
 module_id uuid PRIMARY KEY REFERENCES modules ON DELETE CASCADE,
 layout jsonb NOT NULL, original text, overrides jsonb NOT NULL DEFAULT '{}',
 revision bigint NOT NULL DEFAULT 1, updated timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE cover_versions (
 module_id uuid REFERENCES cover_recipes ON DELETE CASCADE,
 lang text NOT NULL, shape text NOT NULL CHECK(shape IN ('wide','social','portrait','square')),
 fingerprint text NOT NULL, caption jsonb, image uuid REFERENCES media_images,
 claim uuid, error text, retry timestamptz, PRIMARY KEY(module_id,lang,shape)
);
CREATE INDEX cover_versions_image ON cover_versions(image);
CREATE FUNCTION localized_art(mid uuid,locale text,format_name text) RETURNS text LANGUAGE sql STABLE AS $$
 SELECT '/media/images/'||image||'.avif' FROM cover_versions
 WHERE module_id=mid AND lang=locale AND shape=format_name
$$;
