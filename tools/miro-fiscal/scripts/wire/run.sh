#!/usr/bin/env bash
# Test-only fixture, no real provider. Site shares a disposable database's loopback.
set -euo pipefail
cd "$(dirname "$0")/../.."
sdk=${1:?AIDL directory}
serial=${2:?emulator serial}
image=${3:?local miropencart image}
[[ $serial =~ ^emulator-[0-9]+$ ]]
[[ $(adb -s "$serial" shell getprop ro.kernel.qemu | tr -d '\r') == 1 ]]
if adb -s "$serial" reverse --list | grep -q 'tcp:17861'; then exit 1;fi
n=miro-test-kkt-$(openssl rand -hex 8)
export KKT_TEST_CONTAINER=$n
db=$(docker run --pull never --network none --name "$n-db" -e POSTGRES_HOST_AUTH_METHOD=trust -d pgvector/pgvector:0.8.7-pg19-bookworm)
cleanup(){
    if [[ -n ${pid:-} ]]; then kill "$pid" || true;fi
    if [[ -n ${forwarded:-} ]];then adb -s "$serial" reverse --remove tcp:17861;fi
    if [[ -n ${site:-} ]];then docker rm -fv "$site" >/dev/null;fi
    docker rm -fv "$db" >/dev/null
}
trap cleanup EXIT
for i in {1..30}; do docker exec "$db" pg_isready -h 127.0.0.1 -U postgres >/dev/null && break;sleep 1;done
site=$(docker run --pull never -d --network "container:$db" --name "$n-site" \
    -e RELEASE_DIR=/app/releases -e MEDIA_DIR=/tmp/public -e DATABASE_URL=postgres://postgres@127.0.0.1/postgres \
    -e PRIMARY_ORIGIN=https://miropencart.ru -e MSPOS_ONLY_TERMINAL=isolated \
    -e MSPOS_DEVICE_SECRET="$(printf '1%.0s' {1..64})" -e MSPOS_ACCEPTANCE=ofd_verified_no_provider_receipts \
    -e MSPOS_MAIL=ofd -e MSPOS_FN=0000000000000001 -e MSPOS_RN=0000000000000002 \
    -e CLOUDPAYMENTS_API_SECRET=isolated-fake -e CLOUDPAYMENTS_PUBLIC_ID=isolated -e CLOUDPAYMENTS_LIVE_SCOPE=smoke -e CLOUDPAYMENTS_MODE=live \
    -e CLOUDPAYMENTS_FISCAL_MODE=cloud_checks -e CLOUDPAYMENTS_SMOKE_MODULE=store-contact-schema "$image")
for i in {1..30};do docker exec "$site" curl -fs http://localhost:8080/readyz >/dev/null && break;sleep 1;done
python3 scripts/wire/relay.py &
pid=$!
sleep 1
kill -0 "$pid"
adb -s "$serial" reverse tcp:17861 tcp:17861
forwarded=yes
WIRE_TEST=1 scripts/stand.sh "$sdk" "$serial"
[[ $(docker exec "$db" psql -U postgres -Atc "select count(*) from cloudkassir_receipts where source='mspos' and document_number='119' and confirmed_at is not null") == 1 ]]
echo "PASS one confirmed receipt after replay"
[[ $(docker exec "$db" psql -U postgres -Atc "select count(*) from cloudkassir_receipts where source='mspos' and document_number='120' and kind='IncomeReturn' and amount_kopecks=1000 and confirmed_at is not null") == 1 ]]
[[ $(docker exec "$db" psql -U postgres -Atc "select count(*) from mspos_jobs") == 2 ]]
[[ $(docker exec "$db" psql -U postgres -Atc "select count(*) from ledger_entries where entry_type='refund_debit' and amount_kopecks=-1000") == 1 ]]
echo "PASS confirmed full refund, duplicate notification, single debit"
python3 scripts/wire/cards.py
