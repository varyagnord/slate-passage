SET LOCAL lock_timeout = '3s';

-- Published contract. Introduce a new revision for future changes, never rewrite grants.
CREATE VIEW first50_offer AS
SELECT '2.4'::text AS revision,50 AS capacity,20 AS sales,6000000::bigint AS cap,
       180 AS days,500::smallint AS rate1,180 AS days1,1000::smallint AS rate2,180 AS days2,
       365 AS catalog_days;
ALTER TABLE author_launch_program ADD COLUMN joining_id uuid REFERENCES seller_agreements(id),
    ADD COLUMN offer_revision text, ADD COLUMN catalog_until timestamptz;
CREATE UNIQUE INDEX launch_joining ON author_launch_program(joining_id) WHERE joining_id IS NOT NULL;

-- One permanent number per verified taxpayer, including after account changes.
CREATE TABLE first50_seats (
    slot smallint PRIMARY KEY CHECK (slot BETWEEN 1 AND 50),
    agreement uuid UNIQUE REFERENCES seller_agreements(id)
);
INSERT INTO first50_seats SELECT slot_number,joining_id FROM author_launch_program;
CREATE FUNCTION reserve_first50_seat() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(50502026);
    INSERT INTO first50_seats VALUES (NEW.slot_number,NEW.joining_id);
    RETURN NEW;
END $$;
CREATE TRIGGER reserve_first50_seat BEFORE INSERT ON author_launch_program
FOR EACH ROW EXECUTE FUNCTION reserve_first50_seat();

CREATE TABLE first50_modules (
    participant uuid REFERENCES author_launch_program ON DELETE CASCADE,
    module_id uuid NOT NULL,
    opened timestamptz NOT NULL,
    expires timestamptz NOT NULL CHECK(expires>opened),
    PRIMARY KEY(participant,module_id)
);
CREATE TABLE first50_notices (
    participant uuid REFERENCES author_launch_program ON DELETE CASCADE,
    event text NOT NULL,
    due timestamptz NOT NULL,
    body text NOT NULL,
    delivered timestamptz,
    lease_until timestamptz,
    PRIMARY KEY(participant,event)
);
CREATE INDEX first50_due ON first50_notices(due) WHERE delivered IS NULL;

CREATE VIEW first50_eligible AS
    SELECT sa.* FROM seller_agreements sa
      JOIN users u ON u.id=sa.user_id JOIN seller_profiles sp ON sp.user_id=u.id
      JOIN legal_documents d ON d.id=sa.legal_doc_id CROSS JOIN platform_fiscal_config f
      WHERE sa.kind='joining_statement' AND sa.inn=sp.inn
        AND sa.legal_type=sp.legal_type AND sp.legal_type<>'individual_free_only'
        AND f.singleton AND sp.inn<>coalesce(f.issuer_inn,'2900000310')
        AND u.is_seller AND u.seller_status='approved' AND NOT u.is_ai_bot AND NOT u.is_anonymized
        AND sp.selling_state NOT IN ('declined_archived','suspended_admin') AND u.role_code IN ('buyer','seller') AND u.staff_fee_bps IS NULL
        AND sp.verified_at IS NOT NULL AND d.doc_type='seller_agency_offer'
        AND d.is_active AND d.effective_from<=now() AND sa.doc_version=d.version AND d.version='2.4';

CREATE FUNCTION first50_sync(owner_id uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    p author_launch_program%ROWTYPE;
    cfg first50_offer%ROWTYPE;
    a seller_agreements%ROWTYPE;
    n int;
    t timestamptz := transaction_timestamp();
    boundary timestamptz;
    finish timestamptz;
    m record;
BEGIN
    -- Serialize milestone checks per seller before reading either side. Under
    -- READ COMMITTED the next query observes the preceding sign/publish commit.
    PERFORM pg_advisory_xact_lock(hashtextextended(owner_id::text, 5050238));
    IF NOT EXISTS(SELECT FROM modules WHERE seller_id=owner_id AND status='published'
          AND NOT is_demo AND NOT is_free AND price_kopecks>0) THEN RETURN; END IF;
    SELECT * INTO a FROM first50_eligible WHERE user_id=owner_id ORDER BY signed_at,id LIMIT 1;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT * INTO p FROM author_launch_program WHERE seller_id=owner_id;
    IF NOT FOUND THEN
        PERFORM pg_advisory_xact_lock(50502026);
        SELECT * INTO STRICT cfg FROM first50_offer;
        IF EXISTS(SELECT FROM first50_seats s JOIN seller_agreements r ON r.id=s.agreement WHERE r.inn=a.inn) THEN RETURN; END IF;
        SELECT coalesce(max(slot),0)+1 INTO n FROM first50_seats;
        IF n>cfg.capacity THEN RETURN; END IF;
        boundary := t + make_interval(days=>cfg.days1);
        finish := boundary + make_interval(days=>cfg.days2);
        INSERT INTO author_launch_program(slot_number,seller_id,invite_code,joining_id,offer_revision,
            started_at,first_published_at,catalog_until,stage1_ends_at,stage2_ends_at,stage1_days,stage2_days,
            stage1_fee_bps,stage2_fee_bps,promo_zero_scope,promo_zero_sales_limit,promo_zero_gmv_cap_kopecks,
            promo_zero_days,notes)
        VALUES(n,owner_id,'FIRST50-'||n||'-'||uuidv7(),a.id,cfg.revision,t,t,t+make_interval(days=>cfg.catalog_days),
            boundary,finish,cfg.days1,cfg.days2,cfg.rate1,cfg.rate2,'per_module',cfg.sales,cfg.cap,cfg.days,
            'Миграция автора · автоматическое подключение') RETURNING * INTO p;
        INSERT INTO first50_notices VALUES
         (p.id,'joined',t,'Вы в программе «Первые 50 авторов». Вне квоты — 5% до '||
            to_char(boundary AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||', затем 10% до '||
            to_char(finish AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК. Условия и остатки льгот — в кабинете.',NULL,NULL),
         (p.id,'stage1',boundary-interval '14 days','С '||to_char(boundary AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК ставка программы меняется с 5% на 10%. Квоты модулей сохраняются.',NULL,NULL),
         (p.id,'stage2',finish-interval '14 days','С '||to_char(finish AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК после 10% действует базовый тариф. Доступные льготы сохраняются.',NULL,NULL);
    END IF;
    IF p.joining_id IS NULL OR t>=p.catalog_until OR p.status<>'active' OR
       NOT EXISTS(SELECT FROM seller_agreements WHERE id=p.joining_id AND inn=a.inn) THEN RETURN; END IF;
    FOR m IN INSERT INTO first50_modules
        SELECT p.id,id,t,t+make_interval(days=>p.promo_zero_days) FROM modules
         WHERE seller_id=owner_id AND status='published' AND NOT is_demo AND NOT is_free AND price_kopecks>0
        ON CONFLICT DO NOTHING RETURNING module_id,expires
    LOOP
        INSERT INTO first50_notices VALUES(p.id,'module:'||m.module_id,m.expires-interval '14 days',
            'Срок стартовой квоты модуля «'||(SELECT left(title,100) FROM modules WHERE id=m.module_id)||'» заканчивается '||
            to_char(m.expires AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК. Проверьте остаток и ставку в кабинете.',NULL,NULL);
    END LOOP;
END $$;

-- All eligibility milestones may arrive in any order. Checkout rechecks before pricing.
CREATE FUNCTION first50_milestone() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='modules' THEN PERFORM first50_sync(NEW.seller_id);
    ELSIF TG_TABLE_NAME='users' THEN PERFORM first50_sync(NEW.id);
    ELSE PERFORM first50_sync(NEW.user_id); END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER first50_publish AFTER INSERT OR UPDATE OF status,seller_id,is_demo,is_free,price_kopecks ON modules
FOR EACH ROW WHEN (NEW.status='published' AND NOT NEW.is_demo AND NOT NEW.is_free AND NEW.price_kopecks>0)
EXECUTE FUNCTION first50_milestone();
CREATE TRIGGER first50_approve AFTER UPDATE OF seller_status,is_seller ON users
FOR EACH ROW WHEN (NEW.is_seller AND NEW.seller_status='approved') EXECUTE FUNCTION first50_milestone();
CREATE TRIGGER first50_verify AFTER INSERT OR UPDATE OF verified_at,inn,legal_type,selling_state ON seller_profiles
FOR EACH ROW WHEN (NEW.verified_at IS NOT NULL) EXECUTE FUNCTION first50_milestone();
CREATE TRIGGER first50_sign AFTER INSERT ON seller_agreements
FOR EACH ROW WHEN (NEW.kind='joining_statement') EXECUTE FUNCTION first50_milestone();

-- The contract remains the source for the fee even if there is an individual schedule.
-- An independent offer must not conflict with WITHOUT OVERLAPS on commission_schedules.
CREATE VIEW first50_active AS
 SELECT p.*, CASE WHEN now()<stage1_ends_at THEN stage1_fee_bps
                  WHEN now()<stage2_ends_at THEN stage2_fee_bps END AS launch_rate
 FROM author_launch_program p
 WHERE p.status='active' AND (p.joining_id IS NULL OR EXISTS
   (SELECT FROM first50_eligible a WHERE a.id=p.joining_id AND a.user_id=p.seller_id));

CREATE VIEW first50_windows AS
 SELECT p.seller_id,m.module_id,m.expires FROM first50_active p JOIN first50_modules m ON p.id=m.participant;

-- Revision 2.4 preserves the signed offset provision in §6.1.1.
CREATE OR REPLACE VIEW npd_settlement_events AS
 SELECT 'fee'::text AS event,order_id AS reference,seller_id,agreement_id,doc_version,
        received_at AS event_at,sum(fee)::bigint AS amount,
        CASE WHEN received_at IS NULL THEN 'missing_collection'
             WHEN bool_or(fee<0 OR gross<>net+fee OR (fee>0 AND (booked IS NULL OR booked_fee IS DISTINCT FROM fee))) THEN 'mismatch'
             WHEN bool_or(check_access) THEN 'access_review'
             WHEN doc_version IN ('2.3','2.4') THEN 'offset' ELSE 'contract_review' END AS status
 FROM npd_fee_lines
 GROUP BY order_id,seller_id,agreement_id,doc_version,received_at
 HAVING sum(fee)<>0 OR bool_or(gross<>net+fee)
 UNION ALL
 -- Partial refunds require reconciliation against the prior fiscal document.
 -- Never derive a cash amount from a fresh percentage or charge the full fee twice.
 SELECT 'refund',f.item_id,f.seller_id,f.agreement_id,f.doc_version,
        (SELECT max(e.movement_at) FROM npd_tax_events e WHERE e.item_id=f.item_id AND e.amount<0),
        CASE WHEN f.refunded=f.gross THEN f.fee END,
        CASE WHEN f.refunded=f.gross THEN 'refund_review' ELSE 'partial_review' END
 FROM npd_fee_lines f WHERE f.refunded>0 AND f.fee>0
 UNION ALL
 -- Exactly one row per bank match even if there are multiple order lines.
 SELECT CASE WHEN b.kind='executed' THEN 'payout' ELSE 'bank_return' END,
        coalesce(posting.id,p.id),p.seller_id,NULL::uuid,NULL::text,posting.booked_at,
        coalesce(b.matched_amount,posting.amount),
        CASE WHEN posting.id IS NULL OR NOT st.bank_api OR posting.currency<>'RUB'
              OR posting.amount<>coalesce(b.matched_amount,posting.amount)
              OR (b.kind='executed' AND (posting.direction<>'debit' OR posting.amount<>p.amount))
              OR (b.kind='returned' AND posting.direction<>'credit')
             THEN 'bank_review' ELSE 'payment_review' END
 FROM payout_instructions p JOIN payout_statement_matches b ON b.instruction_id=p.id
 LEFT JOIN payout_bank_postings posting ON posting.id=b.posting_id
 LEFT JOIN payout_bank_statements st ON st.id=posting.statement_id
 WHERE b.kind IN ('executed','returned') AND EXISTS (
 SELECT FROM payout_allocations pa JOIN npd_fee_lines f ON f.item_id=pa.item_id
 WHERE pa.instruction_id=p.id AND p.seller_id=f.seller_id
 );

-- Compare paid license lines to the standard fee at launch. No uncollected holds.
CREATE VIEW first50_totals AS
 SELECT p.id AS participant, sum(i.line_total_kopecks)::bigint AS gross,
        sum(greatest(0,trunc(i.line_total_kopecks::numeric *
           CASE i.sale_legal_model WHEN 'sublicense_platform' THEN 2000 ELSE 1500 END/10000)
           -i.platform_fee_kopecks))::bigint AS saved
 FROM author_launch_program p JOIN order_items i ON i.seller_id=p.seller_id
 JOIN orders o ON o.id=i.order_id
 LEFT JOIN cloudpayments_orders cp ON cp.order_id=o.id
 LEFT JOIN business_orders bo ON bo.order_id=o.id
 WHERE p.joining_id IS NOT NULL AND o.created_at>=p.started_at AND o.status='paid'
   AND i.refunded_by IS NULL AND i.sale_legal_model IN ('agent','sublicense_platform')
   AND NOT coalesce(cp.is_test,false) AND NOT coalesce(cp.smoke,false) AND NOT coalesce(bo.is_test,false)
   AND (i.commission_reason LIKE 'promo_zero_%' OR i.commission_reason LIKE 'first50_%'
     OR i.commission_reason LIKE 'direct_author_traffic_%')
 GROUP BY p.id;

-- Renewals use the current stage, never a license-sale quota.

CREATE OR REPLACE FUNCTION snapshot_subscription_split() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rate integer;
BEGIN
 SELECT CASE WHEN NOT coalesce(f.is_agent_sale,false) THEN 0
 ELSE coalesce(u.staff_fee_bps,least(p.launch_rate,coalesce(m.custom_commission_bps,(SELECT fee_bps FROM live_commission_schedules
   WHERE ((scope_kind='module' AND scope_id=m.id)
    OR (scope_kind='seller' AND scope_id=s.seller_id) OR (scope_kind='category' AND scope_id=m.category_id)
    OR scope_kind='global') ORDER BY scope_priority,id LIMIT 1),c.default_agent_fee_bps))) END
 INTO STRICT rate FROM module_subscriptions s JOIN modules m ON m.id=s.module_id AND m.seller_id=s.seller_id
 JOIN users u ON u.id=s.seller_id LEFT JOIN marketplace_seller_fiscal f ON f.seller_id=u.id
 LEFT JOIN first50_active p ON p.seller_id=u.id
 CROSS JOIN platform_fiscal_config c WHERE s.id=NEW.subscription_id AND c.singleton;
 NEW.platform_fee_kopecks:=trunc(NEW.amount_kopecks::numeric*rate/10000);
 NEW.seller_net_kopecks:=NEW.amount_kopecks-NEW.platform_fee_kopecks;
 RETURN NEW;
END $$;
