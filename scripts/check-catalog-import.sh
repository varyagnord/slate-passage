#!/usr/bin/env bash
# Private archives and captured public pages stay on the workstation.
# Usage: scripts/check-catalog-import.sh <snapshots> <archive.zip> [...]
set -euo pipefail
umask 077
(( $# >= 2 )) || { echo "Expected snapshot directory and local module archives" >&2; exit 2; }
export GR7_SNAPSHOTS
GR7_SNAPSHOTS=$(realpath -e -- "$1")
shift
export GR04_PROFILE="$GR7_SNAPSHOTS/profile" GR04_CARD="$GR7_SNAPSHOTS/live1"
unset GR7_RESULT
for page in "$GR04_PROFILE" "$GR7_SNAPSHOTS"/live{0..6}; do
  [[ -s $page && -f $page ]] || { echo 'Missing snapshot' >&2; exit 2; }
done
GR7_PACKAGES=''
for file in "$@"; do
  file=$(realpath -e -- "$file")
  [[ -f $file && -s $file && $file != *:* ]] || exit 2
  GR7_PACKAGES="${GR7_PACKAGES:+$GR7_PACKAGES:}$file"
done
export GR7_PACKAGES
cd "$(dirname "$0")/.."
temp=$(mktemp -d)
db=''
cleanup() {
  if [[ -n $db ]]; then docker stop -t 2 "$db" >/dev/null; fi
  rm -rf -- "$temp"
}
trap cleanup EXIT
# No imported production connection strings, invoice exports or output paths.
db=$(docker run --rm -d -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=fixture pgvector/pgvector:0.8.7-pg19-bookworm)
for i in {1..45}; do
  if docker exec "$db" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; then break; fi
  sleep 1
done
docker exec "$db" pg_isready -U postgres -h 127.0.0.1
address=$(docker port "$db" 5432/tcp)
[[ $address =~ ^127\.0\.0\.1:[0-9]+$ ]]
isolated=(env -i "PATH=$PATH" "HOME=$HOME" "DATABASE_URL=postgres://postgres:fixture@$address/postgres"
  "GR04_TEST_DATABASE=postgres://postgres:fixture@$address/postgres"
  "AUTH_SETTINGS_KEY=$(openssl rand -base64 32 | tr '/+' '_-' | cut -c1-43)"
  "PRIMARY_ORIGIN=http://localhost:18587" "DOCS_ORIGIN=http://docs.localhost:18587"
  "RELEASE_DIR=$temp/releases" "MEDIA_DIR=$temp/media" "MONITOR_DIR=$temp/monitor"
  "GR7_SNAPSHOTS=$GR7_SNAPSHOTS" "GR04_PROFILE=$GR04_PROFILE" "GR04_CARD=$GR04_CARD"
  "GR7_PACKAGES=$GR7_PACKAGES" "CP_EXPORT=$temp/synthetic.csv")
cat >"$temp/synthetic.csv" <<'CSV'
Номер;Сайт;# заказа;Тип;Сумма операции;Валюта;Сумма комиссии;Сумма возмещения;Валюта возмещения;Дата возмещения;Статус;Сумма НДС (сверху) к сумме комиссии;Банк
11;miropencart.ru;019af100-0000-7000-8000-000000000001;Оплата;10,00;RUB;3,90;5,24;RUB;17.12.2026;Завершена;0,86;TBank
12;fixture.invalid;fixture;Оплата;100,00;RUB;2,00;97,56;RUB;17.12.2026;Завершена;0,44;TBank
CSV
"${isolated[@]}" scripts/miro-cargo run --locked --offline --bin miropencart-app -- migrate
for name in cp_credits::tests::check_private_export live_catalog::tests::live_example \
            live_catalog::seven_card_preview live_catalog::inspect_local_packages transfers::import_fixture; do
  "${isolated[@]}" scripts/miro-cargo test --locked --offline --bin miropencart-app \
    "routes::$name" -- --ignored --exact --nocapture | tee "$temp/result"
  grep -q 'test result: ok. 1 passed;' "$temp/result"
done
