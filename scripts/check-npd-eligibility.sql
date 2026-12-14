-- Disposable migrated demo database only. No queue entry or outbound request.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
 seller uuid := uuidv7();
 owner_id uuid := '019af100-0000-7000-8000-000000000001';
 test_inn text := '500100732259';
 today date := (now() AT TIME ZONE 'Europe/Moscow')::date;
 profile text;
 decision text;
BEGIN
 INSERT INTO users(id,username,display_name,ref_code,is_seller,seller_status)
 VALUES(seller,'npd_gate_fixture','Автор проверки','npd-gate-fixture',true,'approved');
 IF payout_tax_problem(seller) IS NULL THEN RAISE EXCEPTION 'missing profile allowed'; END IF;
 INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at,selling_state,npd_own_work_confirmed_at)
 VALUES(seller,'Автор','npd','self_employed_npd','Тестовый автор',test_inn,now(),'active',now());
 INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload)
 VALUES(test_inn,'fns_npd',today-1,'npd_active','{}');
 IF payout_tax_problem(seller) IS NULL THEN RAISE EXCEPTION 'yesterday check allowed'; END IF;
 INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload)
 VALUES(test_inn,'fns_npd',today,'npd_active','{}');
 IF payout_tax_problem(seller) IS NULL THEN RAISE EXCEPTION 'missing outside income allowed'; END IF;
 INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
 VALUES(seller,test_inn,today,npd_tax_limit()-10000,'fixture',owner_id);
 FOREACH profile IN ARRAY ARRAY['self_employed_npd','ip'] LOOP
    UPDATE seller_profiles SET legal_type=profile WHERE user_id=seller;
    UPDATE payout_npd_requests SET state='active' WHERE seller_id=seller;
    FOREACH decision IN ARRAY ARRAY['npd_inactive','error','npd_active'] LOOP
      UPDATE taxpayer_checks SET status=decision WHERE inn=test_inn AND check_kind='fns_npd' AND check_date=today;
      IF (payout_tax_problem(seller) IS NULL) IS DISTINCT FROM (decision='npd_active') THEN
        RAISE EXCEPTION 'unexpected gate result % %',profile,decision;
      END IF;
    END LOOP;
    IF npd_capacity(seller,10000) IS NOT TRUE OR npd_capacity(seller,10001) IS NOT FALSE THEN
      RAISE EXCEPTION 'income limit mismatch %',profile;
    END IF;
 END LOOP;
 UPDATE seller_profiles SET npd_own_work_confirmed_at=NULL WHERE user_id=seller;
 IF payout_tax_problem(seller) IS NULL THEN RAISE EXCEPTION 'unconfirmed authorship allowed'; END IF;
END $$;
ROLLBACK;
