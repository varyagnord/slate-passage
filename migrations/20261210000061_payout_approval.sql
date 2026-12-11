CREATE TABLE payout_owner_approvals (
    instruction_id uuid NOT NULL REFERENCES payout_instructions,
    business_day date NOT NULL DEFAULT ((now() AT TIME ZONE 'Europe/Moscow')::date),
    owner_id uuid NOT NULL REFERENCES users CHECK(owner_id='019af100-0000-7000-8000-000000000001'),
    approved_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY(instruction_id,business_day)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON payout_owner_approvals
FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE TABLE payout_owner_notices (
    id uuid PRIMARY KEY DEFAULT uuidv7(), dedup text UNIQUE NOT NULL, title text NOT NULL,
    target text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), read_at timestamptz
);
CREATE INDEX payout_unread_notices ON payout_owner_notices(id) WHERE read_at IS NULL;

CREATE TABLE payout_npd_evidence (
    id uuid PRIMARY KEY DEFAULT uuidv7(),seller_id uuid NOT NULL REFERENCES seller_profiles(user_id),
    inn text NOT NULL, business_day date NOT NULL, outside_income bigint NOT NULL CHECK(outside_income>=0),
    evidence_ref text NOT NULL CHECK(length(trim(evidence_ref)) BETWEEN 4 AND 200),
    owner_id uuid NOT NULL REFERENCES users CHECK(owner_id='019af100-0000-7000-8000-000000000001'),
    recorded_at timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON payout_npd_evidence
FOR EACH ROW EXECUTE FUNCTION forbid_immutable_mutation();

CREATE FUNCTION payout_tax_problem(seller uuid) RETURNS text LANGUAGE sql STABLE AS $$
 WITH profile AS (SELECT * FROM seller_profiles WHERE user_id=seller),
 clock AS (SELECT (now() AT TIME ZONE 'Europe/Moscow')::date AS today),
 evidence AS (SELECT e.* FROM payout_npd_evidence e,profile p,clock WHERE e.seller_id=p.user_id AND e.inn=p.inn
     AND e.business_day=today ORDER BY e.id DESC LIMIT 1)
 SELECT CASE
 WHEN p.user_id IS NULL OR p.verified_at IS NULL OR p.legal_type='individual_free_only'
      THEN 'Для этого профиля денежные выплаты закрыты.'
 WHEN p.legal_type='ooo' AND p.tax_regime='npd' OR p.tax_regime='none'
      OR p.legal_type='self_employed_npd' AND p.tax_regime<>'npd'
      THEN 'Проверьте налоговый режим в профиле автора.'
 WHEN p.tax_regime<>'npd' THEN NULL
 WHEN p.npd_own_work_confirmed_at IS NULL THEN 'Подтвердите авторство решения.'
 WHEN NOT EXISTS(SELECT FROM taxpayer_checks t WHERE t.inn=p.inn AND t.check_kind='fns_npd' AND t.check_date=today AND t.status='npd_active')
      THEN 'Нужна положительная проверка НПД на сегодня.'
 WHEN e.id IS NULL THEN 'Нужны сведения о доходах автора вне площадки на сегодня.'
 WHEN e.outside_income+coalesce((SELECT sum(i.line_total_kopecks) FROM order_items i JOIN orders o ON o.id=i.order_id
     WHERE i.seller_id=p.user_id AND o.paid_at IS NOT NULL AND o.status IN ('paid','refunded')
       AND NOT EXISTS(SELECT FROM business_orders b WHERE b.order_id=o.id AND b.is_test)
       AND NOT EXISTS(SELECT FROM cloudpayments_orders c WHERE c.order_id=o.id AND (c.is_test OR c.smoke))
       AND extract(year FROM o.paid_at AT TIME ZONE 'Europe/Moscow')=extract(year FROM today)),0)>
       least(240000000,coalesce((SELECT npd_annual_limit_kopecks FROM platform_fiscal_config LIMIT 1),240000000))
      THEN 'Годовой лимит НПД исчерпан. Требуется сверка.'
 END FROM clock LEFT JOIN profile p ON true LEFT JOIN evidence e ON true
$$;

CREATE FUNCTION payout_needs_approval(target uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
 SELECT i.amount+coalesce((SELECT sum(prev.amount) FROM payout_instructions prev
   WHERE prev.seller_id=i.seller_id AND prev.id<>i.id AND EXISTS(
     SELECT FROM payout_instruction_events e WHERE e.instruction_id=prev.id AND e.kind IN ('submitted','exported','unknown')
       AND (e.recorded_at AT TIME ZONE 'Europe/Moscow')::date=(now() AT TIME ZONE 'Europe/Moscow')::date)),0)>=15000000
 FROM payout_instructions i WHERE i.id=target
$$;

CREATE FUNCTION payout_guard_recipient() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE problem text;
BEGIN
 PERFORM user_id FROM seller_profiles WHERE user_id=NEW.seller_id FOR UPDATE;
 problem:=payout_tax_problem(NEW.seller_id);
 IF problem IS NOT NULL THEN RAISE EXCEPTION '%',problem USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER guard_recipient BEFORE INSERT ON payout_instructions FOR EACH ROW EXECUTE FUNCTION payout_guard_recipient();

CREATE FUNCTION payout_guard_dispatch() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE seller uuid; problem text;
BEGIN
 SELECT seller_id INTO STRICT seller FROM payout_instructions WHERE id=NEW.instruction_id;
 PERFORM user_id FROM seller_profiles WHERE user_id=seller FOR UPDATE;
 -- A later acknowledgement of a previously transmitted instruction must still be recorded.
 IF EXISTS(SELECT FROM payout_instruction_events e WHERE e.instruction_id=NEW.instruction_id AND e.kind IN ('submitted','exported','unknown')) THEN RETURN NEW; END IF;
 problem:=payout_tax_problem(seller);
 IF problem IS NOT NULL THEN RAISE EXCEPTION '%',problem USING ERRCODE='23514'; END IF;
 IF payout_needs_approval(NEW.instruction_id) AND NOT EXISTS(SELECT FROM payout_owner_approvals a
    WHERE a.instruction_id=NEW.instruction_id AND a.business_day=(now() AT TIME ZONE 'Europe/Moscow')::date)
 THEN RAISE EXCEPTION 'Требуется подтверждение выплаты владельцем' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER guard_first_dispatch BEFORE INSERT ON payout_instruction_events FOR EACH ROW
 WHEN(NEW.kind IN ('exported','submitted','unknown')) EXECUTE FUNCTION payout_guard_dispatch();

CREATE FUNCTION payout_notice_on_incident() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO payout_owner_notices(dedup,title,target) VALUES('incident:'||NEW.id,'Требуется сверка банковского движения',
    '/admin/payouts#instruction-'||NEW.instruction_id) ON CONFLICT DO NOTHING;
 RETURN NULL;
END $$;
CREATE TRIGGER notice_after_incident AFTER INSERT ON payout_incidents FOR EACH ROW EXECUTE FUNCTION payout_notice_on_incident();

CREATE TRIGGER guard_export BEFORE INSERT ON payout_exports FOR EACH ROW EXECUTE FUNCTION payout_guard_dispatch();
CREATE TRIGGER guard_bank_submission BEFORE INSERT ON payout_bank_attempts FOR EACH ROW EXECUTE FUNCTION payout_guard_dispatch();

CREATE FUNCTION payout_notice_on_reserve() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF payout_needs_approval(NEW.id) OR
    (SELECT coalesce(sum(amount),0) FROM payout_instruction_status WHERE seller_id=NEW.seller_id AND state='reserved')>=15000000 THEN
   INSERT INTO payout_owner_notices(dedup,title,target) VALUES('approval:'||NEW.id,'Проверьте сумму выплаты и подтвердите получателя',
      '/admin/payouts#instruction-'||NEW.id) ON CONFLICT DO NOTHING;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER notice_after_reserve AFTER INSERT ON payout_instructions FOR EACH ROW EXECUTE FUNCTION payout_notice_on_reserve();
