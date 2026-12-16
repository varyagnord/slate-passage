#!/bin/bash
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077
job=$(runuser -u varyagnord -- env -i MIRO_ART_PROFILE="${MIRO_ART_PROFILE:-flux}" HOME=/home/varyagnord PATH=/usr/bin:/bin /usr/bin/python3 -IB /usr/local/lib/miro-art-relay.py)
[[ -z $job ]] && exit 0
[[ $job =~ ^([a-f0-9]{32}|compare)$ ]] || exit 1
[[ ! -e /run/miro-art-window ]] || exit 0
systemctl start "miro-art@$job.service"
