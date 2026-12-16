"""Generate disposable PostgreSQL test. Pipe to psql in a fresh container only."""
import re
from pathlib import Path
src=Path('crates/app/src/routes/mspos.rs').read_text()
mail=Path('crates/app/src/services/receipt_mail.rs').read_text()
print(r"""
\set ON_ERROR_STOP on
BEGIN;
CREATE SCHEMA mspos_disposable;
SET LOCAL search_path=mspos_disposable,pg_catalog;
CREATE TABLE orders(id uuid PRIMARY KEY,status text,total_kopecks bigint,fiscal_receipt_status text,fiscal_receipt_payload jsonb);
CREATE TABLE cloudpayments_orders(order_id uuid PRIMARY KEY,smoke boolean,is_test boolean,terminal_public_id text,expires_at timestamptz,
fiscal_source text CONSTRAINT cloudpayments_orders_fiscal_source_check CHECK(fiscal_source IN('cloud_checks','npd_kkt')));
CREATE TABLE cloudkassir_receipts(id text PRIMARY KEY,order_id uuid,kind text,amount_kopecks bigint,fiscal_number text,document_number text,
 fiscal_sign text,receipt_url text,source text,confirmed_at timestamptz,refund_transaction_id text);
""")
print(Path('migrations/20261215000118_mspos.sql').read_text())
print(Path('migrations/20261216000127_fiscal_choice.sql').read_text())
cmds=re.findall(r'"((?:WITH |SELECT |UPDATE |INSERT INTO )[^"]+)"',src+'\n'+mail)
for i,q in enumerate(cmds):
    print(f'PREPARE stmt{i} AS {q};')
def stmt(prefix):
    return 'stmt'+str(next(i for i,s in enumerate(cmds) if s.startswith(prefix)))
print(f"""
INSERT INTO cloudpayments_orders VALUES(gen_random_uuid(),true,false,'T',now(),'mspos');
DO $$
BEGIN
 BEGIN
 UPDATE cloudpayments_orders SET fiscal_source='cloud_checks';
 RAISE EXCEPTION 'route mutation allowed' USING ERRCODE='22000';
 EXCEPTION WHEN raise_exception THEN NULL; END;
 BEGIN
 INSERT INTO cloudpayments_orders VALUES(gen_random_uuid(),false,false,'T',now(),'mspos');
 RAISE EXCEPTION 'public receipt accepted'; EXCEPTION WHEN check_violation THEN NULL; END;
END $$;
INSERT INTO mspos_jobs(order_id,operation,kind,amount,body)
 SELECT order_id,'sale','Income',1000,'{{}}' FROM cloudpayments_orders;
INSERT INTO mspos_jobs(order_id,operation,kind,amount,body)
 SELECT order_id,'cloud:01','IncomeReturn',500,'{{}}' FROM cloudpayments_orders;
EXECUTE {stmt("WITH next")}('T');
EXECUTE {stmt("WITH next")}('T');
DO $$ BEGIN
 IF (SELECT count(*) FROM mspos_jobs WHERE claimed_at IS NOT NULL AND kind='Income')<>1
 OR EXISTS(SELECT FROM mspos_jobs WHERE claimed_at IS NOT NULL AND kind='IncomeReturn') THEN RAISE EXCEPTION 'dispatch'; END IF;
END $$;
UPDATE mspos_jobs SET proof='{{"fn":"000","fd":123}}',ofd_at=now() WHERE kind='Income';
EXECUTE {stmt("WITH next")}('T');
EXECUTE {stmt("WITH candidate")};
EXECUTE {stmt("WITH candidate")};
DO $$ BEGIN
 IF (SELECT count(*) FROM mspos_jobs WHERE claimed_at IS NOT NULL)<>2
 OR (SELECT count(*) FROM mspos_jobs WHERE email_reserved IS NOT NULL)<>1 THEN RAISE EXCEPTION 'claim'; END IF;
 BEGIN
 UPDATE mspos_jobs SET proof='{{"fn":"000","fd":123}}' WHERE kind='IncomeReturn';
 RAISE EXCEPTION 'duplicate fiscal identity allowed'; EXCEPTION WHEN unique_violation THEN NULL; END;
END $$;
ROLLBACK;
""")
