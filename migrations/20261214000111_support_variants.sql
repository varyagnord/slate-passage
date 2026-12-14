-- Keep legacy mandate identifiers verbatim. Each variant has its own exact consent.
CREATE FUNCTION billing_months(unit text) RETURNS integer LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT CASE unit WHEN 'monthly' THEN 1 WHEN 'quarterly' THEN 3 WHEN 'yearly' THEN 12
 ELSE CASE WHEN unit ~ '^m([24-9]|10|11)$' THEN substr(unit,2)::int END END
$$;
ALTER TABLE module_subscription_plans
 DROP CONSTRAINT module_subscription_plans_interval_unit_check,
 DROP CONSTRAINT module_subscription_plans_billing_model_check,
 ADD COLUMN service_code text,
 ADD COLUMN service_scope text,
 ADD CONSTRAINT billing_period CHECK (billing_months(interval_unit) IS NOT NULL),
 ADD CONSTRAINT service_variant CHECK (
  (service_code IS NULL AND service_scope IS NULL AND billing_model IN ('active_license','updates_support')
    AND interval_unit IN ('monthly','quarterly','yearly'))
  OR (billing_model='support' AND service_code IS NOT NULL AND service_code ~ '^[a-z0-9_-]{1,24}$'
    AND service_scope IS NOT NULL AND length(btrim(service_scope)) BETWEEN 10 AND 600
    AND support_kopecks IS NOT DISTINCT FROM price_kopecks AND support_schedule IS NOT DISTINCT FROM 'monthly'
    AND code=service_code||':'||billing_months(interval_unit)::text)),
 ADD UNIQUE(module_id,service_code,interval_unit);
ALTER TABLE module_subscriptions DROP CONSTRAINT module_subscriptions_mandate_interval_check,
 ADD CHECK(mandate_interval IS NULL OR billing_months(mandate_interval) IS NOT NULL);
CREATE FUNCTION protect_variant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.service_code IS NOT NULL AND
 (OLD.title,OLD.service_scope) IS DISTINCT FROM (NEW.title,NEW.service_scope)
 AND EXISTS(SELECT FROM module_subscriptions WHERE plan_id=OLD.id)
 THEN RAISE EXCEPTION 'agreed support scope is immutable' USING ERRCODE='23514',CONSTRAINT='subscribed_terms';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER protect_variant BEFORE UPDATE ON module_subscription_plans FOR EACH ROW EXECUTE FUNCTION protect_variant();

CREATE FUNCTION validate_support_subscription() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM module_subscription_plans p WHERE p.id=NEW.plan_id AND p.billing_model='support'
 AND (NEW.license_id IS NOT NULL OR (p.seller_id,p.module_id,p.price_kopecks) IS DISTINCT FROM
 (NEW.seller_id,NEW.module_id,NEW.price_kopecks) OR (NEW.auto_renew AND
 (NEW.mandate_interval,NEW.mandate_amount) IS DISTINCT FROM (p.interval_unit,p.price_kopecks))))
 THEN RAISE EXCEPTION 'support subscription mismatch' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER support_consent BEFORE INSERT OR UPDATE ON module_subscriptions FOR EACH ROW EXECUTE FUNCTION validate_support_subscription();

CREATE OR REPLACE FUNCTION support_installments(total bigint,starts timestamptz,ends timestamptz,n integer)
RETURNS TABLE(seq integer,amount bigint,due timestamptz) LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT i,total/n+CASE WHEN i<=total%n THEN 1 ELSE 0 END,
 CASE WHEN i=n THEN ends ELSE ((starts AT TIME ZONE 'Europe/Moscow')+make_interval(months=>i)) AT TIME ZONE 'Europe/Moscow' END
 FROM generate_series(1,CASE WHEN n BETWEEN 1 AND 12 THEN n ELSE 0 END) i WHERE total>=n AND ends>starts
$$;

-- Gross exposure only. Never credit this to the withdrawable balance.
CREATE VIEW support_stage_review AS
 SELECT i.id AS invoice_id,s.seller_id,p.title,j.installment,j.due_at,j.offset_kopecks,j.state,j.service_reference,
 (i.status='paid' AND j.state='issued' AND j.service_reference IS NOT NULL AND j.due_at<=now()
  AND EXISTS(SELECT FROM subscription_receipt_jobs b WHERE b.invoice_id=i.id AND b.kind='income' AND b.state='issued')
  AND NOT EXISTS(SELECT FROM subscription_receipt_jobs r WHERE r.invoice_id=i.id AND
    ((r.kind='refund' AND r.state<>'voided') OR r.state='reconcile'))) AS ready_for_review
 FROM subscription_receipt_jobs j JOIN subscription_invoices i ON i.id=j.invoice_id
 JOIN module_subscriptions s ON s.id=i.subscription_id JOIN module_subscription_plans p ON p.id=s.plan_id
 WHERE j.kind='support_offset';

ALTER TABLE subscription_receipt_jobs ADD COLUMN attested_by uuid REFERENCES users;
CREATE INDEX support_review_due ON subscription_receipt_jobs(due_at,invoice_id)
 WHERE kind='support_offset' AND state='awaiting_service';
