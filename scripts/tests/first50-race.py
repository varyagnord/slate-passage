"""Run only on a new isolated launchqa database. Leaves 50 synthetic participants."""
from concurrent.futures import ThreadPoolExecutor
from subprocess import run
import sys
from pathlib import Path

def sql(text):
    return run(['docker','exec','-i',sys.argv[1],'psql','-XqAt','-U','postgres','-d','launchqa','-v','ON_ERROR_STOP=1'],input=text,text=True,capture_output=True,check=True).stdout.strip()

def task(statement):
    try: return sql(statement)
    except Exception as ex:
        print(ex.stderr[:450]);raise

assert sql("select count(*) from author_launch_program;")=='0'
task("""
INSERT INTO legal_documents(doc_type,version,title,body_md,body_sha256)
VALUES('seller_agency_offer','2.4','test','test',repeat('0',64));
INSERT INTO users(username,display_name,ref_code,role_code,is_seller,seller_status)
 SELECT 'launch'||i,'Test '||i,'launch'||i,'seller',true,'approved' FROM generate_series(1,58) i;
INSERT INTO seller_profiles(user_id,public_brand_name,legal_type,inn,verified_at,selling_state,tax_regime)
 SELECT id,'Test','ip',lpad(substring(username from 7),12,'0'),now(),'active','usn_no_vat' FROM users WHERE username LIKE 'launch%';
""")
sign="""INSERT INTO seller_agreements(user_id,legal_type,doc_version,inn,kind,legal_doc_id,sign_method,profile_snapshot,doc_sha256,agreement_number)
 SELECT u.id,'ip','2.4',sp.inn,'joining_statement',d.id,'paper_manual','{{}}',repeat('0',64),u.username
 FROM users u JOIN seller_profiles sp ON u.id=sp.user_id CROSS JOIN legal_documents d WHERE d.version='2.4' AND u.username='launch{}';"""
publish="""INSERT INTO modules(seller_id,category_id,slug,title,short_summary,status,is_demo,is_free,price_kopecks)
 SELECT u.id,(SELECT category_id FROM modules LIMIT 1),u.username,'Test','Test','published',false,false,123400
 FROM users u WHERE username='launch{}';"""
with ThreadPoolExecutor(max_workers=9) as executor:
    list(executor.map(task,["BEGIN;"+sign.format(1)+"SELECT pg_sleep(.3);COMMIT;",publish.format(1)]))
    assert sql("select count(*) from first50_seats;")=='1'
    task(''.join(sign.format(i) for i in range(2,59)))
    list(executor.map(task,[publish.format(i) for i in range(2,59)]))
assert sql("select count(*),max(slot),count(distinct agreement) from first50_seats;")=='50|50|50'
assert sql("select count(*) from first50_modules;")=='50'
assert sql("select count(*) from first50_notices;")=='200'
quote=Path('crates/app/src/routes/first50_quote.sql').read_text()
assert sql("PREPARE q(uuid,uuid) AS "+quote+"; EXECUTE q("+sql("SELECT quote_literal(seller_id)||','||quote_literal(module_id) FROM first50_windows LIMIT 1;")+");")=='per_module|20|6000000|700|t|5000|500'
print('OK: concurrent signature/publication, 58 accounts, 50 seats, 200 notices and SQL checkout quote')
