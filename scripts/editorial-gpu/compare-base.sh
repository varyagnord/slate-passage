#!/bin/bash
# Local profiles only. No client prompts, no public API, no publication.
set -euo pipefail
cd /home/varyagnord/miro-art
ready=$(runuser -u varyagnord -- python3 -c 'import json;print("models/base/"+json.load(open("bin/z-base.lock.json"))["revision"]+"/.ready")')
until test -s "$ready"; do sleep 300; done
for pair in z:175a base:175b; do
  key=$(printf "%s%.28d" "${pair#*:}" 0)
  test ! -f "results/$key/.complete" || continue
  test ! -e "results/$key" || exit 1
  while test -e jobs/pending.json || test -e /run/miro-art-window;do sleep 60;done
  runuser -u varyagnord -- python3 - "$key" "${pair%:*}" <<'PY'
from pathlib import Path
import json,sys
file=Path("jobs")/(sys.argv[1]+".json")
data=dict(profile=sys.argv[2],plain=3,briefs=[
    "Photograph of a rainy St Petersburg courtyard, red bike, wet paving, reflections, natural dusk",
    "Macro studio photograph of a cobalt parcel tied with gold ribbon, shallow depth of field, linen cloth",
    "An enamel sign reading OPEN 24 on a green wooden shop door with a brass handle, daylight",
    "Several small cardboard packages linked to a shopping cart by a golden thread",
    "Three aligned emerald servers behind a cobalt shield, left side empty for a title",
    "Cash register beside a smartphone on a clean counter, one continuous paper receipt"])
if not file.exists():
    with file.open("x") as f:json.dump(data,f)
elif json.loads(file.read_text())!=data:raise ValueError("ID conflict")
PY
  systemctl start "miro-art@$key.service"
  until test -s "results/$key/.complete" && ! test -e /run/miro-art-window; do
    if systemctl is-failed --quiet "miro-art@$key.service"; then exit 1;fi
    sleep 30
  done
done
