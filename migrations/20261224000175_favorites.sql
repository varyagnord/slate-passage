CREATE TABLE customer_favorites (
 user_id uuid REFERENCES users ON DELETE CASCADE,
 module_id uuid REFERENCES modules ON DELETE CASCADE,
 saved_at timestamptz NOT NULL DEFAULT now(),
 price bigint NOT NULL, version text NOT NULL,
 note text NOT NULL DEFAULT '' CHECK(length(note)<=1000),
 watches text[] NOT NULL DEFAULT '{}',
 seen jsonb NOT NULL DEFAULT '{}',
 check_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(user_id,module_id)
);
CREATE INDEX favorites_recent ON customer_favorites(user_id,saved_at DESC,module_id);
CREATE INDEX favorites_reverse ON customer_favorites(module_id,user_id);
CREATE INDEX favorites_due ON customer_favorites(check_at) WHERE watches <> '{}';
CREATE TABLE favorite_collections (
 id uuid PRIMARY KEY DEFAULT uuidv7(), user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
 title text NOT NULL CHECK(length(btrim(title)) BETWEEN 1 AND 96),
 share_key uuid UNIQUE, expires_at timestamptz,
 UNIQUE(user_id,id)
);
CREATE TABLE favorite_members (
 user_id uuid NOT NULL, collection_id uuid NOT NULL, module_id uuid NOT NULL,
 PRIMARY KEY(user_id,collection_id,module_id),
 FOREIGN KEY(user_id,collection_id) REFERENCES favorite_collections(user_id,id) ON DELETE CASCADE,
 FOREIGN KEY(user_id,module_id) REFERENCES customer_favorites(user_id,module_id) ON DELETE CASCADE
);
CREATE INDEX favorites_members_by_module ON favorite_members(user_id,module_id);
CREATE TABLE favorite_settings (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 enabled boolean NOT NULL DEFAULT true, sharing boolean NOT NULL DEFAULT true,
 collections boolean NOT NULL DEFAULT true, alerts boolean NOT NULL DEFAULT true,
 min_drop int NOT NULL DEFAULT 1 CHECK(min_drop BETWEEN 1 AND 100)
);
INSERT INTO favorite_settings DEFAULT VALUES;
CREATE TABLE favorite_pairs (
 lhs uuid REFERENCES modules ON DELETE CASCADE, rhs uuid REFERENCES modules ON DELETE CASCADE,
 support int NOT NULL,PRIMARY KEY(lhs,rhs)
);
CREATE INDEX favorites_rank ON favorite_pairs(lhs,support DESC);
CREATE FUNCTION favorite_snapshot(m modules) RETURNS jsonb LANGUAGE sql STABLE AS $$
 SELECT jsonb_build_object('price',module_public_unit_price(m.id,m.price_kopecks),
 'version',m.current_version,'available',m.status='published',
 'builds',m.compatible_builds,'php',m.compatible_php)
$$;
