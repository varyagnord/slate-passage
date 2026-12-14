-- Unknown historical allocations must be reviewed before a charge is reserved.
ALTER TABLE module_subscription_plans ADD COLUMN support_kopecks bigint,
 ADD CONSTRAINT subscription_support_split CHECK
 (support_kopecks BETWEEN 0 AND price_kopecks AND
  (billing_model <> 'active_license' OR support_kopecks < price_kopecks));
ALTER TABLE subscription_invoices ADD COLUMN receipt_lines jsonb,
 ADD CONSTRAINT subscription_lines_array CHECK
 (jsonb_typeof(receipt_lines)='array' AND jsonb_array_length(receipt_lines) BETWEEN 1 AND 2);

-- Price of the rights is the residual. Each sum is in integer kopecks.
-- Rights start on delivery. Support is prepaid and needs a later offset receipt.
CREATE FUNCTION subscription_lines(title text, model text, total bigint, support bigint, starts timestamptz, ends timestamptz)
RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
 SELECT jsonb_agg(jsonb_build_object('label',label||left(title,55)||' '||to_char(starts AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY')||'–'||to_char((ends-interval '1 microsecond') AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),
   'object',subject,'method',method,'amount_kopecks',amount) ORDER BY subject DESC)
 FROM (VALUES
    (CASE WHEN model='active_license' THEN 'Право использования ПО ' ELSE 'Права на обновления ПО ' END,9,4,total-support),
    ('Техническая поддержка ',4,1,support)
 ) items(label,subject,method,amount) WHERE amount>0
$$;

-- Freeze the agreed terms. A seller can create a new code for a different offer.
CREATE FUNCTION protect_subscribed_plan() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.module_id,NEW.seller_id,NEW.code,NEW.billing_model,NEW.interval_unit,NEW.price_kopecks,
     NEW.support_kopecks,NEW.grace_days,NEW.trial_days)
    IS DISTINCT FROM
    (OLD.module_id,OLD.seller_id,OLD.code,OLD.billing_model,OLD.interval_unit,OLD.price_kopecks,
     OLD.support_kopecks,OLD.grace_days,OLD.trial_days)
    AND EXISTS (SELECT FROM module_subscriptions WHERE plan_id=OLD.id)
 THEN RAISE EXCEPTION 'subscription plan terms are in use' USING ERRCODE='23514',CONSTRAINT='subscribed_terms';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER protect_subscribed_plan BEFORE UPDATE ON module_subscription_plans
 FOR EACH ROW EXECUTE FUNCTION protect_subscribed_plan();
CREATE INDEX subscriptions_plan_fk ON module_subscriptions(plan_id);

-- No external effect on insertion. Delivery needs an authorised fiscal adapter.
CREATE TABLE subscription_receipt_jobs (
 invoice_id uuid NOT NULL REFERENCES subscription_invoices(id) ON DELETE RESTRICT,
 kind text NOT NULL CHECK(kind IN ('income','support_offset','refund')),
 lines jsonb NOT NULL CHECK(jsonb_typeof(lines)='array' AND jsonb_array_length(lines)>0),
 electronic_kopecks bigint NOT NULL CHECK(electronic_kopecks>=0),
 offset_kopecks bigint NOT NULL CHECK(offset_kopecks>=0),
 state text NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','awaiting_service','issued','voided','reconcile')),
 provider_document_id text,
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(invoice_id,kind),
 CHECK((kind='support_offset' AND electronic_kopecks=0 AND offset_kopecks>0)
 OR (kind IN ('income','refund') AND electronic_kopecks>0 AND offset_kopecks=0)),
 CHECK(state<>'issued' OR nullif(btrim(provider_document_id),'') IS NOT NULL)
);
CREATE INDEX subscription_fiscal_pending ON subscription_receipt_jobs(created_at)
 WHERE state IN ('pending','reconcile');
