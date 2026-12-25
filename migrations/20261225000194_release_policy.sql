-- Only the owner can issue a time-limited rule. Bind every module rule to its current seller.
CREATE TABLE release_rules(
 id uuid PRIMARY KEY DEFAULT uuidv7(), seller_id uuid NOT NULL REFERENCES users,
 module_id uuid REFERENCES modules, automatic boolean NOT NULL, paused boolean NOT NULL,
 allow_reviewed boolean NOT NULL, reason text NOT NULL CHECK(length(btrim(reason)) BETWEEN 5 AND 320),
 actor uuid NOT NULL REFERENCES users, created_at timestamptz NOT NULL DEFAULT now(),
 expires_at timestamptz NOT NULL, revoked_at timestamptz, revoked_by uuid REFERENCES users,
 CHECK(expires_at > created_at AND expires_at <= created_at + interval '90 days')
);
CREATE UNIQUE INDEX release_rule_scope ON release_rules(seller_id,module_id) NULLS NOT DISTINCT WHERE revoked_at IS NULL;
CREATE TABLE release_observations(
 id uuid PRIMARY KEY DEFAULT uuidv7(), seller_id uuid NOT NULL REFERENCES users,
 module_id uuid NOT NULL REFERENCES modules, fingerprint text NOT NULL CHECK(length(fingerprint)=64),
 files text NOT NULL, version text NOT NULL, seen_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(seller_id,module_id,fingerprint)
);
CREATE TABLE release_reviews(
 id uuid PRIMARY KEY DEFAULT uuidv7(), observation uuid NOT NULL REFERENCES release_observations,
 actor uuid NOT NULL REFERENCES users, reason text NOT NULL CHECK(length(btrim(reason)) BETWEEN 5 AND 320),
 created_at timestamptz NOT NULL DEFAULT now(), revoked_at timestamptz,
 expires_at timestamptz NOT NULL DEFAULT now()+interval '30 days'
);
CREATE UNIQUE INDEX active_review ON release_reviews(observation) WHERE revoked_at IS NULL;
CREATE VIEW effective_release_rule AS
 SELECT m.id AS module_id,m.seller_id,r.id,r.automatic,r.paused,r.allow_reviewed,r.expires_at
 FROM modules m JOIN LATERAL (
 SELECT * FROM release_rules s WHERE s.seller_id=m.seller_id AND (s.module_id=m.id OR s.module_id IS NULL)
 AND s.revoked_at IS NULL AND s.expires_at>now() ORDER BY s.module_id NULLS LAST LIMIT 1
 ) r ON true;
CREATE VIEW allowed_release_reviews AS
 SELECT r.module_id,r.seller_id,r.id AS rule_id,v.id AS review_id,o.fingerprint
 FROM effective_release_rule r JOIN release_observations o USING(module_id,seller_id)
 JOIN release_reviews v ON v.observation=o.id
 WHERE r.allow_reviewed AND v.revoked_at IS NULL AND v.expires_at>now();
ALTER TABLE release_candidates ADD COLUMN automatic_rule uuid REFERENCES release_rules;
CREATE TABLE release_rule_usage(
 release_id uuid NOT NULL REFERENCES module_releases ON DELETE CASCADE,
 rule_id uuid NOT NULL REFERENCES release_rules,review_id uuid NOT NULL REFERENCES release_reviews,
 applied_at timestamptz NOT NULL DEFAULT now(),PRIMARY KEY(release_id,rule_id,review_id)
);
