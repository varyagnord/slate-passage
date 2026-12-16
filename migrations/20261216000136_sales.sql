-- Inherit the previous deployment policy until the first explicit owner decision.
CREATE TABLE card_sales (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 revision bigint NOT NULL DEFAULT 0,
 scope text NOT NULL DEFAULT 'inherit' CHECK(scope IN ('inherit','off','smoke','public')),
 own boolean NOT NULL DEFAULT true, authors boolean NOT NULL DEFAULT true,
 npd boolean NOT NULL DEFAULT false,
 CHECK(scope <> 'public' OR own OR authors)
);
INSERT INTO card_sales DEFAULT VALUES;
CREATE TABLE card_sales_history (
 revision bigint PRIMARY KEY, actor uuid NOT NULL, changed_at timestamptz NOT NULL DEFAULT now(),
 scope text NOT NULL, own boolean NOT NULL, authors boolean NOT NULL, npd boolean NOT NULL
);
ALTER TABLE mspos_control ADD COLUMN catalog boolean NOT NULL DEFAULT false;
ALTER TABLE cloudpayments_orders DROP CONSTRAINT cloudpayments_orders_check,
 ADD CONSTRAINT mspos_live_only CHECK(fiscal_source <> 'mspos' OR NOT is_test);
ALTER TABLE mspos_jobs DROP CONSTRAINT mspos_jobs_amount_check,
 ADD CONSTRAINT mspos_jobs_amount_check CHECK(amount BETWEEN 1 AND 100000000);

-- Bind the existing owner's products only. No checkout or invoice permission is granted here.
UPDATE modules m SET activation_sku=v.sku, domain_policy='required_at_checkout'
FROM (VALUES
 ('01a25005-7c65-766f-8ba7-c20d30166237'::uuid,'tbank-acquiring','tbank_acquiring'),
 ('01a2506e-aa43-7b70-97fe-22cb2a01304f','sapsan','batch_edit_sapsan'),
 ('01a2506e-aa43-7422-862a-d28aaac5aa54','indexnow','index_now'),
 ('01a2506e-aa42-70b3-83ac-16fd0ff86fb2','strizh','social_login'),
 ('01a2506e-aa43-7106-95f1-ba41b83f7ca6','google-indexing-api','indexing_google_api')
) v(id,slug,sku)
WHERE m.id=v.id AND m.slug=v.slug AND m.seller_id='019af100-0000-7000-8000-000000000001'
AND NOT m.checkout_ready AND (m.activation_sku IS NULL OR m.activation_sku=v.sku)
AND (m.activation_sku=v.sku OR NOT EXISTS(SELECT FROM order_items i WHERE i.module_id=m.id));
CREATE INDEX activation_due_by_time ON marketplace_activation_events(next_attempt_at,id) WHERE delivered_at IS NULL;
