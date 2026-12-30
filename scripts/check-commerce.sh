#!/usr/bin/env bash
# Disposable standalone database. No production credentials.
set -euo pipefail
cd "$(dirname "$0")/.."
db=$(docker run --rm -d -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=fixture pgvector/pgvector:0.8.7-pg19-bookworm)
trap 'docker stop -t 1 "$db" >/dev/null' EXIT
export PRIMARY_ORIGIN=http://localhost:18587 DOCS_ORIGIN=http://docs.localhost:18587
export RENEWAL_FIXTURE=1
export CLOUDPAYMENTS_MODE=test CLOUDPAYMENTS_LIVE_SCOPE=public CLOUDPAYMENTS_PUBLIC_ID=test_fixture CLOUDPAYMENTS_API_SECRET=mock-only CLOUDKASSIR_API_SECRET=mock-only
DATABASE_URL="postgres://postgres:fixture@$(docker port "$db" 5432)/postgres"
AUTH_SETTINGS_KEY=$(openssl rand -base64 32 | tr '/+' '_-' | cut -c1-43)
export DATABASE_URL AUTH_SETTINGS_KEY
for i in {1..45};do
  if docker exec "$db" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1;then break;fi
  sleep 1
done
docker exec "$db" pg_isready -U postgres -h 127.0.0.1
scripts/miro-cargo run --locked --bin miropencart-app -- migrate
docker exec -i "$db" psql -U postgres -X -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,verified_at,selling_state,inn)
 SELECT seller_id,'Fixture','usn_no_vat','ooo','Fixture',now(),'active',issuer_inn FROM modules CROSS JOIN platform_fiscal_config LIMIT 1
 ON CONFLICT (user_id) DO UPDATE SET inn=excluded.inn;
SQL
docker exec -i "$db" psql -U postgres -X -v ON_ERROR_STOP=1 < scripts/tests/author-fees-v44.sql
docker cp scripts/tests/lab-matrix-v44.sql "$db":/tmp/lab-matrix.sql
docker cp lab/systemd/production.sql "$db":/tmp/production.sql
docker exec "$db" sed -i "s|../../lab/systemd/production.sql|production.sql|" /tmp/lab-matrix.sql
docker exec "$db" psql -U postgres -X -v ON_ERROR_STOP=1 -f /tmp/lab-matrix.sql
for name in commerce npd-eligibility exchange-funding;do
  docker exec -i "$db" psql -U postgres -X -v ON_ERROR_STOP=1 <"scripts/check-$name.sql"
done
for name in one_refunded_license_keeps_sibling one_refunded_license_mixed_sellers checkout_roundtrip unlimited_requests_still_enforce_the_shared_token_budget renewal_races recurring_roundtrip npd_http_roundtrip;do
  result=$(scripts/miro-cargo test --locked --bin miropencart-app "$name" -- --ignored) || { echo "$result"; exit 1; }
  echo "$result"
  grep -q "test result: ok. 1 passed" <<<"$result"
done
# Last test, on the just-created throwaway DB only. 32 competitors for three slots.
docker exec -i "$db" psql -X -U postgres -v ON_ERROR_STOP=1 <<'SQL'
CREATE TABLE race_fixture(client int primary key,sub uuid);
DO $$
DECLARE
 seller uuid; buyer uuid; product uuid; plan uuid; sub uuid;
 today date:=(now() AT TIME ZONE 'Europe/Moscow')::date;
BEGIN
 SELECT id,seller_id INTO STRICT product,seller FROM modules LIMIT 1;
 SELECT id INTO STRICT buyer FROM users WHERE id<>seller LIMIT 1;
 UPDATE seller_profiles SET inn='500100732259',tax_regime='npd',legal_type='ip',verified_at=now(),
    selling_state='active',npd_own_work_confirmed_at=now() WHERE user_id=seller;
 UPDATE payout_npd_requests SET state='active' WHERE inn='500100732259';
 UPDATE taxpayer_checks SET status='npd_active' WHERE inn='500100732259';
 INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
 VALUES(seller,'500100732259',today,npd_tax_limit()-30000,'concurrency-test','019af100-0000-7000-8000-000000000001');
 INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule)
 VALUES(product,seller,uuidv7()::text,'Fixture','updates_support','monthly',10000,3000,'period') RETURNING id INTO plan;
 FOR c IN 0..31 LOOP
 INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,payment_provider,price_kopecks,current_period_end,next_charge_at,auto_renew,mandate_at,mandate_amount,mandate_interval,payment_token_cipher)
 VALUES(plan,product,seller,buyer,'cloudpayments',10000,now(),now(),true,now(),10000,'monthly','fake') RETURNING id INTO sub;
 INSERT INTO race_fixture VALUES(c,sub);
 END LOOP;
END $$;
SQL
docker exec -i "$db" sh -c 'cat >/tmp/reserve.sql' <<'SQL'
INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,provider,period_start,period_end,receipt_lines)
 SELECT sub,1,10000,'cloudpayments',now(),now()+interval '1 month',subscription_lines('Stage','updates_support',10000,3000,now(),now()+interval '1 month')
 FROM race_fixture WHERE client=:client_id;
SQL
docker exec "$db" pgbench -U postgres -n -c32 -j4 -t1 -f /tmp/reserve.sql postgres
test "$(docker exec "$db" psql -XAt -U postgres -c 'select count(*) from subscription_invoices join race_fixture on sub=subscription_id')" = 3
echo 'PASS 32 competing renewals, exactly three reservations within remaining capacity'
