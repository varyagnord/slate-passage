-- The exchange switch stops intake. Existing parties retain access to their rooms.
CREATE TABLE exchange_settings_history(
 id uuid PRIMARY KEY DEFAULT uuidv7(), actor uuid NOT NULL REFERENCES users,
 changed_at timestamptz NOT NULL DEFAULT now(), previous jsonb NOT NULL, current_settings jsonb NOT NULL);
CREATE FUNCTION audit_exchange_settings() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO exchange_settings_history(actor,previous,current_settings)
 VALUES(current_setting('miro.exchange_actor')::uuid,to_jsonb(OLD),to_jsonb(NEW));
 RETURN NEW;
END $$;
CREATE TRIGGER exchange_settings_audit AFTER UPDATE ON exchange_settings
 FOR EACH ROW EXECUTE FUNCTION audit_exchange_settings();

ALTER TABLE payout_npd_requests ALTER COLUMN requested_by DROP NOT NULL,
 ADD COLUMN priority smallint NOT NULL DEFAULT 0,
 ADD COLUMN queued_at timestamptz NOT NULL DEFAULT now(),
 ADD COLUMN reason text NOT NULL DEFAULT '',
 ADD COLUMN generation integer NOT NULL DEFAULT 1;
CREATE INDEX npd_queued ON payout_npd_requests(check_date,priority DESC,next_attempt,id) WHERE state='queued';
CREATE TABLE npd_attempts(
 request_id uuid NOT NULL REFERENCES payout_npd_requests ON DELETE CASCADE,
 generation int NOT NULL, attempt int NOT NULL, reason text NOT NULL,
 http_status int, checked_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(request_id,generation,attempt));
CREATE FUNCTION schedule_npd(seller uuid, urgency smallint) RETURNS void LANGUAGE sql AS $$
 INSERT INTO payout_npd_requests(seller_id,inn,check_date,priority)
 SELECT user_id,inn,(now() AT TIME ZONE 'Europe/Moscow')::date,urgency
 FROM seller_profiles WHERE user_id=seller AND verified_at IS NOT NULL AND inn ~ '^[0-9]{12}$'
 AND (legal_type='self_employed_npd' OR legal_type='ip' AND tax_regime='npd')
 ON CONFLICT(seller_id,inn,check_date) DO UPDATE SET priority=excluded.priority
 WHERE payout_npd_requests.state='queued' AND payout_npd_requests.priority<excluded.priority
$$;
CREATE FUNCTION queue_profile_npd() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM schedule_npd(NEW.user_id,1::smallint);
 RETURN NEW;
END $$;
CREATE TRIGGER verify_profile_npd AFTER INSERT OR UPDATE OF inn,verified_at,tax_regime,legal_type ON seller_profiles
 FOR EACH ROW EXECUTE FUNCTION queue_profile_npd();

-- Use one ledger of outstanding exposure for every check, including the pilot checkout.
CREATE INDEX npd_open_invoices ON subscription_invoices(subscription_id,period_start) INCLUDE(amount_kopecks)
 WHERE status='pending' AND voided_at IS NULL;
CREATE INDEX npd_exchange_pending ON exchange_deals(executor_id) WHERE status IN ('awaiting_funding','in_progress','disputed','completed');
ALTER TABLE exchange_settlement_queue ADD COLUMN confirmed_at timestamptz, ADD CONSTRAINT transfer_date CHECK(state<>'confirmed' OR confirmed_at IS NOT NULL) NOT VALID;
ALTER FUNCTION npd_year_income(uuid,date) RENAME TO npd_store_income;
CREATE FUNCTION npd_year_income(seller uuid,today date) RETURNS numeric LANGUAGE sql STABLE AS $$
 SELECT npd_store_income(seller,today)
 + coalesce((SELECT sum(i.amount_kopecks) FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
    WHERE s.seller_id=seller AND i.status='paid'
    AND extract(year FROM i.paid_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
 + coalesce((SELECT sum(q.executor_net+q.platform_fee) FROM exchange_settlement_queue q JOIN exchange_deals d ON d.id=q.deal_id
    WHERE d.executor_id=seller AND q.state='confirmed'
    AND extract(year FROM q.confirmed_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)
$$;
ALTER FUNCTION npd_capacity(uuid,bigint) RENAME TO npd_store_capacity;
CREATE FUNCTION npd_capacity(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT additional>=0 AND npd_store_capacity(seller,additional+
   coalesce((SELECT sum(i.amount_kopecks)::bigint FROM subscription_invoices i JOIN module_subscriptions s ON s.id=i.subscription_id
     WHERE s.seller_id=seller AND i.status='pending' AND i.voided_at IS NULL),0)+
   coalesce((SELECT sum(coalesce(q.executor_net+q.platform_fee,d.gross_kopecks))::bigint
     FROM exchange_deals d LEFT JOIN exchange_settlement_queue q ON q.deal_id=d.id
     WHERE d.executor_id=seller AND d.status IN ('awaiting_funding','in_progress','disputed','completed')
       AND q.state IS DISTINCT FROM 'confirmed'),0))
$$;

CREATE FUNCTION commerce_allowed(seller uuid,additional bigint) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT EXISTS(SELECT FROM seller_profiles WHERE user_id=seller AND verified_at IS NOT NULL AND selling_state IN ('active','grace_period')
   AND payout_tax_problem(seller) IS NULL AND (tax_regime<>'npd' OR
   (inn ~ '^[0-9]{12}$' AND NOT EXISTS(SELECT FROM payout_npd_requests r WHERE r.inn=seller_profiles.inn
     AND r.check_date=(now() AT TIME ZONE 'Europe/Moscow')::date AND r.state IN ('queued','error','inactive'))
   AND npd_capacity(seller,additional))))
$$;

CREATE FUNCTION guard_exchange_transfer() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE seller uuid;
BEGIN
 SELECT executor_id INTO STRICT seller FROM exchange_deals WHERE id=NEW.deal_id;
 PERFORM user_id FROM seller_profiles WHERE user_id=seller FOR UPDATE;
 IF NOT commerce_allowed(seller,0) THEN RAISE EXCEPTION 'seller not eligible' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER check_before_transfer BEFORE UPDATE OF state ON exchange_settlement_queue
 FOR EACH ROW WHEN(NEW.state='submitted' AND NEW.executor_net>0) EXECUTE FUNCTION guard_exchange_transfer();

-- A service schedule only requests confirmation. Passage of time alone is not delivery.
ALTER TABLE module_subscription_plans ADD COLUMN support_schedule text
 CHECK(support_schedule IN ('monthly','period'));
CREATE FUNCTION freeze_support_schedule() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.support_schedule IS DISTINCT FROM NEW.support_schedule AND
    EXISTS(SELECT FROM module_subscriptions WHERE plan_id=OLD.id)
 THEN RAISE EXCEPTION 'create another plan for new schedule' USING ERRCODE='23514',CONSTRAINT='subscribed_terms'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER freeze_schedule BEFORE UPDATE ON module_subscription_plans FOR EACH ROW EXECUTE FUNCTION freeze_support_schedule();
ALTER TABLE subscription_receipt_jobs DROP CONSTRAINT subscription_receipt_jobs_pkey,
 ADD COLUMN installment integer NOT NULL DEFAULT 1 CHECK(installment BETWEEN 1 AND 12),
 ADD COLUMN due_at timestamptz,
 ADD COLUMN service_reference text,
 ADD PRIMARY KEY(invoice_id,kind,installment);
CREATE UNIQUE INDEX subscription_document_once ON subscription_receipt_jobs(provider_document_id) WHERE provider_document_id IS NOT NULL;
CREATE FUNCTION support_installments(total bigint,starts timestamptz,ends timestamptz,n integer)
RETURNS TABLE(seq integer,amount bigint,due timestamptz) LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT i,total/n+CASE WHEN i<=total%n THEN 1 ELSE 0 END,
 CASE WHEN i=n THEN ends ELSE ((starts AT TIME ZONE 'Europe/Moscow')+make_interval(months=>i)) AT TIME ZONE 'Europe/Moscow' END
 FROM generate_series(1,n) i WHERE n IN (1,3,12) AND total>=n AND ends>starts
$$;

-- Re-evaluate the limit after obtaining the row lock, including earlier rows of a batch.
CREATE FUNCTION check_renewal_reserve() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE seller uuid;
BEGIN
 SELECT seller_id INTO STRICT seller FROM module_subscriptions WHERE id=NEW.subscription_id;
 PERFORM user_id FROM seller_profiles WHERE user_id=seller FOR UPDATE;
 IF NOT commerce_allowed(seller,NEW.amount_kopecks) THEN RETURN NULL; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER reserve_subscription_capacity BEFORE INSERT ON subscription_invoices
 FOR EACH ROW WHEN(NEW.status='pending') EXECUTE FUNCTION check_renewal_reserve();

CREATE FUNCTION enqueue_priority_checks() RETURNS void LANGUAGE sql AS $$
 WITH candidates AS (
 SELECT seller_id,4 AS urgency FROM payout_instruction_status WHERE state='reserved'
 UNION ALL SELECT executor_id,3 FROM exchange_deals WHERE status IN ('awaiting_funding','in_progress','disputed')
 UNION ALL SELECT executor_id,4 FROM exchange_deals d JOIN exchange_settlement_queue q ON q.deal_id=d.id WHERE q.state='pending_review'
 UNION ALL SELECT seller_id,3 FROM module_subscriptions WHERE auto_renew AND status IN ('trialing','active')
    AND (next_charge_at<now()+interval '1 day' OR next_charge_at IS NULL)
 UNION ALL SELECT seller_id,2 FROM npd_pilots WHERE closed_at IS NULL
 UNION ALL SELECT seller_id,2 FROM order_items i JOIN orders o ON o.id=i.order_id WHERE o.status='paid' AND o.paid_at>now()-interval '30 days'
 )
 SELECT schedule_npd(seller_id,max(urgency)::smallint) FROM candidates GROUP BY seller_id ORDER BY seller_id
$$;

CREATE FUNCTION attest_service(i uuid,part int,reference text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 UPDATE subscription_receipt_jobs j SET state='pending',service_reference=btrim(reference)
 WHERE invoice_id=i AND kind='support_offset' AND installment=part AND state='awaiting_service'
 AND due_at<=now() AND length(btrim(reference)) BETWEEN 4 AND 120
 AND EXISTS(SELECT FROM subscription_invoices WHERE id=i AND status='paid')
 AND EXISTS(SELECT FROM subscription_receipt_jobs WHERE invoice_id=i AND kind='income' AND state='issued')
 AND NOT EXISTS(SELECT FROM subscription_receipt_jobs WHERE invoice_id=i AND kind='refund' AND state<>'voided');
 IF NOT FOUND THEN RAISE EXCEPTION 'service confirmation unavailable' USING ERRCODE='23514'; END IF;
END $$;

-- A claimed request is never retried automatically after a timeout.
CREATE TABLE renewal_dispatch(
 invoice_id uuid PRIMARY KEY REFERENCES subscription_invoices ON DELETE RESTRICT,
 request_id uuid NOT NULL UNIQUE DEFAULT uuidv7(),
 state text NOT NULL DEFAULT 'sending' CHECK(state IN ('sending','reconcile','confirmed','declined')),
 started_at timestamptz NOT NULL DEFAULT now(),
 bank_reference text,
 CHECK(state<>'confirmed' OR nullif(btrim(bank_reference),'') IS NOT NULL));
CREATE FUNCTION claim_renewal(i uuid) RETURNS uuid LANGUAGE plpgsql AS $$
DECLARE s module_subscriptions; inv subscription_invoices; ref uuid;
BEGIN
 SELECT * INTO STRICT s FROM module_subscriptions WHERE id=(SELECT subscription_id FROM subscription_invoices WHERE id=i) FOR UPDATE;
 SELECT * INTO STRICT inv FROM subscription_invoices WHERE id=i FOR UPDATE;
 PERFORM user_id FROM seller_profiles WHERE user_id=s.seller_id FOR UPDATE;
 IF NOT s.auto_renew OR s.status NOT IN ('active','trialing') OR inv.status<>'pending' OR inv.voided_at IS NOT NULL
 OR s.payment_provider IS DISTINCT FROM inv.provider OR s.mandate_amount IS DISTINCT FROM inv.amount_kopecks
 OR inv.period_start<>s.current_period_end OR inv.period_start>now() OR inv.period_end<=now()
 OR inv.receipt_lines IS NULL OR NOT commerce_allowed(s.seller_id,0)
 OR NOT EXISTS(SELECT FROM module_subscription_plans p WHERE p.id=s.plan_id AND p.enabled AND p.seller_id=s.seller_id
   AND p.interval_unit=s.mandate_interval AND p.price_kopecks=inv.amount_kopecks AND (p.support_kopecks=0 OR p.support_schedule IS NOT NULL))
 THEN RETURN NULL; END IF;
 INSERT INTO renewal_dispatch(invoice_id) VALUES(i) ON CONFLICT DO NOTHING RETURNING request_id INTO ref;
 RETURN ref;
END $$;
CREATE FUNCTION protect_inflight() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM renewal_dispatch WHERE invoice_id=NEW.id AND state IN ('sending','reconcile'))
 THEN UPDATE renewal_dispatch SET state='reconcile' WHERE invoice_id=NEW.id;
 NEW.voided_at=NULL;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER reconcile_on_cancel BEFORE UPDATE OF voided_at ON subscription_invoices FOR EACH ROW
 WHEN(NEW.voided_at IS NOT NULL) EXECUTE FUNCTION protect_inflight();
ALTER TABLE exchange_settings ADD COLUMN revision bigint NOT NULL DEFAULT 1;

-- Settlement state can only advance with traceable bank evidence.
ALTER TABLE exchange_settlement_queue ADD COLUMN transfer_reference text UNIQUE;
CREATE FUNCTION settlement_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='INSERT' THEN
  IF NEW.state<>'pending_review' THEN RAISE EXCEPTION 'missing review' USING ERRCODE='23514'; END IF;
 ELSE
  IF (OLD.deal_id,OLD.executor_net,OLD.buyer_refund,OLD.platform_fee)
      IS DISTINCT FROM (NEW.deal_id,NEW.executor_net,NEW.buyer_refund,NEW.platform_fee)
     OR NOT ((OLD.state='pending_review' AND NEW.state='submitted')
      OR (OLD.state='submitted' AND NEW.state IN ('confirmed','reconcile'))
      OR (OLD.state='reconcile' AND NEW.state='confirmed'))
  THEN RAISE EXCEPTION 'invalid settlement transition' USING ERRCODE='23514'; END IF;
 END IF;
 IF NEW.state='confirmed' AND (nullif(btrim(NEW.transfer_reference),'') IS NULL OR NEW.confirmed_at IS NULL OR NEW.confirmed_at>clock_timestamp()) THEN
    RAISE EXCEPTION 'missing bank confirmation' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER settlement_safety BEFORE INSERT OR UPDATE ON exchange_settlement_queue FOR EACH ROW EXECUTE FUNCTION settlement_transition();

-- Do not duplicate a charge even if the worker has been restarted between HTTP and commit.
CREATE TABLE renewal_payments (
 invoice_id uuid PRIMARY KEY REFERENCES subscription_invoices ON DELETE RESTRICT,
 provider text NOT NULL, bank_reference text NOT NULL, gross bigint NOT NULL CHECK(gross>0),
 recorded_at timestamptz NOT NULL DEFAULT now(), UNIQUE(provider,bank_reference));
CREATE FUNCTION post_renewal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.status='paid' AND OLD.status='pending' THEN
   INSERT INTO renewal_payments(invoice_id,provider,bank_reference,gross)
    VALUES(NEW.id,NEW.provider,NEW.provider_tx_id,NEW.amount_kopecks);
   UPDATE renewal_dispatch SET state='confirmed',bank_reference=NEW.provider_tx_id WHERE invoice_id=NEW.id;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER renewal_posted AFTER UPDATE OF status ON subscription_invoices FOR EACH ROW EXECUTE FUNCTION post_renewal();
CREATE FUNCTION restrict_daily_tax_check() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.tax_regime='npd' AND NEW.verified_at IS NOT NULL AND NEW.inn IS NOT NULL
 AND (TG_OP='INSERT' OR (OLD.inn,OLD.tax_regime,OLD.legal_type,OLD.verified_at) IS DISTINCT FROM
    (NEW.inn,NEW.tax_regime,NEW.legal_type,NEW.verified_at)) THEN
    UPDATE payout_npd_requests SET state='queued',generation=generation+1,attempts=0,next_attempt=now(),
        queued_at=now(),reason='',priority=greatest(priority,1),requested_by=NULL
      WHERE inn=NEW.inn AND seller_id=NEW.user_id AND check_date=(now() AT TIME ZONE 'Europe/Moscow')::date AND state<>'queued';
    UPDATE taxpayer_checks SET status='error' WHERE inn=NEW.inn AND check_kind='fns_npd' AND check_date=(now() AT TIME ZONE 'Europe/Moscow')::date;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER check_changed_identity AFTER INSERT OR UPDATE OF inn,tax_regime,legal_type,verified_at
 ON seller_profiles FOR EACH ROW EXECUTE FUNCTION restrict_daily_tax_check();
