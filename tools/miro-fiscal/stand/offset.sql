-- Disposable PostgreSQL 19 only. Substitute the current Pull query via scripts/test-offset.py.
BEGIN;
CREATE TEMP TABLE current_payout_reports AS SELECT uuidv7() id, uuidv7() seller_id, 'accepted'::text state, now() published_at;
CREATE TEMP TABLE seller_profiles AS SELECT seller_id user_id,'self_employed_npd'::text legal_type,'npd'::text tax_regime,'000000000001'::text inn FROM current_payout_reports;
CREATE TEMP TABLE platform_fiscal_config AS SELECT 'provision_income'::text npd_agent_fee_kkt_mode;
CREATE TEMP TABLE mspos_control AS SELECT false npd_fee_sdk,false subscription_sdk;
CREATE TEMP TABLE npd_agent_fee_receipts (LIKE public.npd_agent_fee_receipts INCLUDING ALL);
CREATE TEMP TABLE mspos_jobs (LIKE public.mspos_jobs INCLUDING ALL);
CREATE TRIGGER npd_fee_receipt_proof AFTER UPDATE OF claimed_at,ofd_at ON mspos_jobs FOR EACH ROW EXECUTE FUNCTION record_npd_fee_receipt_proof();
INSERT INTO npd_agent_fee_receipts(report_version,seller_id,seller_legal_type,seller_inn,report_month,report_revision,receipt_mode,kkt_kind,payment_kind,fiscal_route,gross_kopecks,fee_kopecks,net_kopecks,amount_kopecks,body)
SELECT id,seller_id,legal_type,inn,'2026-11-01',2,'provision_income','Income','provision','mspos',100000,15007,84993,15007,
'{"CustomerReceipt":{"Items":[{"price":150.07,"quantity":1,"label":"Агентское вознаграждение по отчёту агента за 2026-11 (v2)","object":11,"method":4,"amount":150.07,"unitCode":0,"vat":null}],"calculationPlace":"miropencart.ru","taxationSystem":1,"isBso":false,"isInternetPayment":true,"email":"author@example.org","russiaTimeZone":2,"customerInfo":"Тест","amounts":{"provision":150.07}}}'::jsonb
FROM current_payout_reports,seller_profiles;
INSERT INTO mspos_jobs(npd_fee_receipt_id,operation,kind,amount,body)
SELECT id,'npd_fee:'||id,kkt_kind,amount_kopecks,body->'CustomerReceipt' FROM npd_agent_fee_receipts;
-- PULL_QUERY
EXECUTE pull('test',true,'2026-01-01');
UPDATE mspos_control SET npd_fee_sdk=true;
EXECUTE pull('test',false,'2026-01-01');
EXECUTE pull('test',true,NULL);
EXECUTE pull('test',true,'2099-01-01');
UPDATE seller_profiles SET legal_type='ip';
EXECUTE pull('test',true,'2026-01-01');
UPDATE seller_profiles SET legal_type='self_employed_npd';
UPDATE platform_fiscal_config SET npd_agent_fee_kkt_mode='manual_off';
EXECUTE pull('test',true,'2026-01-01');
UPDATE platform_fiscal_config SET npd_agent_fee_kkt_mode='provision_income';
DO $$ BEGIN ASSERT (SELECT state='queued' FROM npd_agent_fee_receipts); END $$;
EXECUTE pull('test',true,'2026-01-01');
UPDATE mspos_jobs SET proof='{"fd":118,"fp":1234,"fn":"0000000000000001"}';
DO $$ BEGIN ASSERT (SELECT state='sending' FROM npd_agent_fee_receipts); END $$;
UPDATE mspos_jobs SET ofd_at=now();
DO $$ BEGIN ASSERT (SELECT state='confirmed' AND document_number='118' FROM npd_agent_fee_receipts); END $$;
EXECUTE pull('test',true,'2026-01-01');
ROLLBACK;
