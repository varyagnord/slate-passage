#!/bin/bash
# Runs in a bounded systemd unit. Never take down the embedding processes.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
service=qwen4-red@0.service
home=/home/varyagnord/miro-art
ready() {
  curl --noproxy '*' -fsS --max-time 10 "http://127.0.0.1:$1/api/ps" | python3 -c 'import json,sys
models={m["name"].split(":")[0] for m in json.load(sys.stdin)["models"]}
sys.exit(not {"snowflake-arctic-embed2","qwen4-35b-a3b"}<=models)'
}
generate() {
  curl --noproxy '*' -fsS --max-time 25 -H 'Content-Type: application/json' "http://127.0.0.1:$1/api/generate" -d '{"model":"qwen4-35b-a3b:atx","prompt":"Return OK","stream":false,"think":false,"options":{"num_predict":8}}' |
    python3 -c 'import json,sys;sys.exit(json.load(sys.stdin).get("done") is not True)'
}
idle() {
  curl --noproxy '*' -fsS --max-time 4 "http://127.0.0.1:${1:-11640}/slots" |python3 -c 'import sys,json;s=json.load(sys.stdin);sys.exit(not s or any(r.get("is_processing") is not False for r in s))'
}
wait_idle() {
  local port=$1
  for i in {1..20}; do
    if idle "$port"; then return 0; fi
    sleep 1
  done
  echo "Busy slot $port, postponing GPU work" >&2
  return 1
}
if [[ ${1:-} == restore ]]; then
  [[ -f /run/miro-art-window ]] || exit 0
  [[ $(cat /run/miro-art-window) == "${INVOCATION_ID:-}" ]] || exit 0
  echo "Restoring GPU0"
  fincore /opt/models/qwen4-atx-4.6/Qwen4-35B-A3B-ATX-24GB-4.6bpw.gguf || :
  for i in {1..3}; do
    systemctl start "$service" qwen4-bridge@0.service || continue
    for j in {1..68}; do
      if curl -fs --max-time 3 http://127.0.0.1:11640/health >/dev/null &&
         systemctl is-active --quiet qwen4-bridge@0.service &&
         python3 /opt/qwen4-red/warm-embed.py 0; then
        if nft list table ip miro_window &>/dev/null; then nft delete table ip miro_window; fi
        if ready 11650 && generate 11650 && ready 11651; then
          unlink /run/miro-art-window
          echo "Restored and checked both slots"
          if systemctl is-enabled --quiet miro-z-cache.timer; then systemctl --no-block restart miro-z-cache.timer || :; fi
          exit 0
        fi
      fi
      sleep 2
    done
  done
  exit 1
fi
[[ ${1:-} =~ ^(smoke|edit8|edit16|editpair|[a-f0-9]{32})$ && ! -e /run/miro-art-window ]] || exit 2
exec 8>/run/miro-art.lock
flock -n 8 || exit 2
[[ ! -e /run/miro-art-window ]] || exit 2
script="$home/bin/cover.py"
if [[ $1 =~ ^[a-f0-9]{32}$ && -f $home/jobs/$1.avif ]];then
  script="$home/bin/edit_bench.py"
fi
if [[ $1 =~ ^[a-f0-9]{32}$ && -f $home/bin/resident.py ]]; then
  script="$home/bin/resident.py"
fi
case "$1" in
  edit8|edit16|editpair) script="$home/bin/edit_bench.py" ;;
esac
job=$1
if [[ $job == editpair ]]; then
  job=suite8
  [[ ! -e $home/results/suite16 && ! -e $home/jobs/pending.json ]] || exit 2
fi
worker=(runuser -u varyagnord -- env -i HOME=/home/varyagnord PATH=/usr/bin:/bin OMP_NUM_THREADS=2 "$home/venv/bin/python" -IBu "$script" "$job")
"${worker[@]}" --check
! nft list table ip miro_window &>/dev/null || exit 3
ready 11650; ready 11651; wait_idle 11641; generate 11651
awk '/^MemAvailable:/{exit ($2 < 20*1024*1024)}' /proc/meminfo
wait_idle 11640
echo "${INVOCATION_ID:?Run inside systemd}" >/run/miro-art-window
nft -f - <<'RULES'
add table ip miro_window
add chain ip miro_window out { type nat hook output priority -105; policy accept; }
add rule ip miro_window out ip daddr 127.0.0.1 tcp dport 11650 counter redirect to :11651
RULES
generate 11650
nft list chain ip miro_window out | grep -Eq 'packets [1-9]'
for i in {1..30}; do
  if [[ -z $(ss -Htn state established '( sport = :11650 )') ]] && idle;then break;fi
  sleep 1
done
[[ -z $(ss -Htn state established '( sport = :11650 )') ]]
idle; ready 11651
echo "GPU1 accepted redirected request. GPU0 idle"
systemctl stop "$service"
ready 11650
if [[ $1 == editpair ]]; then
  for profile in suite8 suite16; do
    ready 11651
    runuser -u varyagnord -- env -i HOME=/home/varyagnord PATH=/usr/bin:/bin OMP_NUM_THREADS=2 /usr/bin/python3 -IBu /usr/local/lib/miro-warm.py "$home/venv/bin/python" -IBu "$script" "$profile"
  done
else
  runuser -u varyagnord -- env -i HOME=/home/varyagnord PATH=/usr/bin:/bin OMP_NUM_THREADS=2 /usr/bin/python3 -IBu /usr/local/lib/miro-warm.py "$home/venv/bin/python" -IBu "$script" "$1"
fi
