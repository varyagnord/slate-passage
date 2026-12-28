from pathlib import Path
import re, os, psycopg
url=os.environ["QA_DATABASE_URL"]
if not re.fullmatch(r"postgres://postgres:fixture@127[.]0[.]0[.]1:[0-9]+/final26",url):
    raise SystemExit("Disposable final26 fixture required")
q=Path('tools/miro-fiscal/stand/offset.sql').read_text()
m=Path('migrations')
views=next(m.glob('*197_npd*')).read_text()
s=next(m.glob('*199_sale*')).read_text()
views+=s[s.index('CREATE VIEW'):s.index('CREATE FUNCTION protect')]
q=q.replace('-- VIEWS',views.replace('CREATE VIEW ', 'CREATE TEMP VIEW ').replace('FUNCTION queue_sale_fee','FUNCTION pg_temp.queue_sale_fee'))
q=q[:q.index('-- PULL_QUERY')]
q+="""
DO $$
DECLARE
 seller uuid:=uuidv7(); contract uuid:=uuidv7(); purchase uuid:=(select id from orders); item uuid:=uuidv7();
BEGIN
 INSERT INTO users(id,email,email_verified_at,is_anonymized) VALUES(seller,'second@example.org',now(),false);
 INSERT INTO seller_agreements(id,user_id,legal_type,doc_version,inn,kind,signed_at) VALUES(contract,seller,'self_employed_npd','2.3','000000000002','joining_statement',now());
 INSERT INTO seller_profiles(user_id,legal_type,inn,legal_name,tax_regime) VALUES(seller,'self_employed_npd','000000000002','Тест','npd');
 INSERT INTO order_items(id,order_id,seller_agreement_id,sale_legal_model,builtin_license,activation_mode,seller_id,line_total_kopecks,pending_slots,platform_fee_kopecks,npd_inn)
 VALUES(item,purchase,contract,'agent',false,'immediate',seller,20000,0,3500,'000000000002');
 INSERT INTO npd_tax_positions(order_id,item_id,seller_id,seller_inn,platform_fee_kopecks,line_total_kopecks,seller_net_kopecks,refunded,received_at)
 VALUES(purchase,item,seller,'000000000002',3500,20000,16500,0,now());
 INSERT INTO ledger_entries(order_id,entry_type,idempotency_key,amount_kopecks,created_at)
 VALUES(purchase,'platform_fee',item::text||':platform_fee',3500,now());
 UPDATE orders SET total_kopecks=120000;
 UPDATE mspos_jobs SET amount=120000 WHERE operation='sale';
 PERFORM pg_temp.queue_sale_fee(purchase);
 PERFORM pg_temp.queue_sale_fee(purchase);
 ASSERT (SELECT count(*)=3 FROM mspos_jobs);
 ASSERT (SELECT amount=3500 AND body->>'email'='second@example.org' FROM mspos_jobs WHERE fee_contract=contract);
 ASSERT (SELECT amount=15007 AND body->>'email'='author@example.org' FROM mspos_jobs WHERE fee_contract<>contract);
END $$;
UPDATE mspos_jobs SET proof='{"fd":117,"fn":"0000000000000001"}' WHERE operation='sale';
UPDATE mspos_control SET sale_fee_sdk=true;
"""
src=Path('crates/app/src/routes/mspos.rs').read_text()
pull,=re.findall(r'"(WITH next AS \(SELECT j.id FROM mspos_jobs[^"]+)"',src)
q+='PREPARE pull AS '+pull+';'
for i in [118,119]:
 q+=f"""EXECUTE pull('test',true,true,true);
 UPDATE mspos_jobs SET proof=jsonb_build_object('fn','0000000000000001','fd',{i}),ofd_at=now() WHERE claimed_at IS NOT NULL AND proof IS NULL;
 """
mail,=re.findall(r'"(WITH candidate AS [^"]+)"',Path('crates/app/src/services/receipt_mail.rs').read_text())
q+=mail+';'+mail+';'+mail+';'
q+="""DO $$ BEGIN ASSERT (SELECT count(*)=2 FROM mspos_jobs WHERE fee_contract IS NOT NULL AND email_reserved IS NOT NULL); END $$;ROLLBACK;"""
with psycopg.connect(url, autocommit=True) as db:
    db.execute(q)
print('Multi-author mail, proof, amounts, retries OK')
