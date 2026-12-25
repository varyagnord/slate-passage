-- Preflight and commit share the same live policy, including file-level withdrawals.
ALTER TABLE release_candidates ADD COLUMN required_reviews text[] NOT NULL DEFAULT '{}';
CREATE VIEW cleared_release_candidates AS
 SELECT c.id FROM release_candidates c
 JOIN modules m ON m.id=c.module_id AND m.seller_id=c.seller_id AND m.edit_revision=c.revision
 LEFT JOIN effective_release_rule r ON r.module_id=c.module_id
 WHERE c.state='approved' AND NOT coalesce(r.paused,false)
 AND (c.automatic_rule IS NULL OR (r.id=c.automatic_rule AND r.automatic))
 AND NOT EXISTS (
   SELECT FROM unnest(c.required_reviews) AS pin(fingerprint)
   WHERE NOT EXISTS (SELECT FROM allowed_release_reviews a WHERE a.module_id=c.module_id
      AND a.seller_id=c.seller_id AND a.fingerprint=pin.fingerprint)
 );
