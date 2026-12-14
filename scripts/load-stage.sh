#!/usr/bin/env bash
# No URL or host argument. Touch only the loopback test site.
set -euo pipefail
cd "$(dirname "$0")/.."
docker network inspect miro-stage_sandbox --format '{{.Internal}}'|grep -qx true
root=http://127.0.0.1:18587
curl -fsS -H 'Host: localhost:18587' "$root/readyz" >/dev/null
for path in /exchange /forum/ocstore-3 '/exchange?category=speed-cwv';do
  for c in 8 32;do
    echo "$path $c"
    hey -disable-redirects -host localhost:18587 -c "$c" -n 3200 "$root$path" |
      awk '/Requests\/sec:|95% in|99% in|\[200\]|Error distribution:/{print} /\[200\]/{ok=$2} END{exit(ok!=3200)}'
  done
done
if [[ "${SUSTAINED:-0}" == 1 ]]; then
  result=$(wrk -t4 -c64 -d30s --latency -H 'Host: localhost:18587' "$root/exchange")
  echo "$result"
  if grep -Eq 'Socket errors|Non-2xx| 0 requests in' <<<"$result";then exit 1;fi
fi
