-- Lock briefly or fail the rollout rather than queue writes behind a migration.
SET LOCAL lock_timeout = '3s';
ALTER TABLE modules ADD COLUMN test_copy boolean NOT NULL DEFAULT true;
ALTER TABLE order_items ADD COLUMN test_copy boolean NOT NULL DEFAULT true;
-- Keep explicit webhook-only main-domain collection unchanged.
UPDATE modules m SET test_copy=false FROM seller_module_integrations s
WHERE s.module_id=m.id AND s.collect_domains AND NOT s.collect_test_domains
  AND m.activation_sku IS NULL AND m.protection_type='none' AND m.licensing_mode<>'builtin_ed25519';
