#!/bin/bash
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077
if [[ ! -e /home/varyagnord/miro-art/jobs/pending.json ]]; then
  runuser -u varyagnord -- env -i HOME=/home/varyagnord PATH=/usr/bin:/bin \
    /usr/bin/python3 -IB /home/varyagnord/miro-art/bin/cover.py smoke --check
fi
job=$(runuser -u varyagnord -- env -i MIRO_ART_PROFILE="${MIRO_ART_PROFILE:-z}" HOME=/home/varyagnord PATH=/usr/bin:/bin /usr/bin/python3 -IB /usr/local/lib/miro-art-relay.py)
[[ -z $job ]] && exit 0
[[ $job =~ ^[a-f0-9]{32}$ ]] || exit 1
[[ ! -e /run/miro-art-window ]] || exit 0
systemctl start "miro-art@$job.service"
