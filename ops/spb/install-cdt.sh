#!/usr/bin/env bash
# Install the release hook on SPB, without touching the application or its image tag.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/refresh-cdt.py
pack=$(mktemp -d)
trap 'rm -rf -- "$pack"' EXIT
cp ops/spb/{static-cdt.py,refresh-cdt.py,verify-cache.py,miro-cdt.service,miro-cdt.timer} "$pack/"
cp scripts/tests/static-cdt.py "$pack/verify-cdt.py"
(cd "$pack"; sha256sum *.py miro-cdt.* >SHA256SUMS; tar cf - *.py miro-cdt.* SHA256SUMS) |
ssh -T spb 'set -eu
command -v brotli >/dev/null
command -v zstd >/dev/null
install -d -m755 /usr/local/lib/miro-cdt /var/lib/miro-cdt
install -d -m700 /var/lib/miro-cdt/state
cd /var/lib/miro-cdt/state
exec 9>lock
flock -w 750 9
tmp=$(mktemp -d)
trap "rm -rf -- $tmp" EXIT
cd "$tmp"
tar xf - --no-same-owner
sha256sum -c SHA256SUMS
for f in *.py SHA256SUMS; do install -m644 "$f" /usr/local/lib/miro-cdt/; done
install -m644 miro-cdt.service miro-cdt.timer /etc/systemd/system/
systemd-analyze verify /etc/systemd/system/miro-cdt.service /etc/systemd/system/miro-cdt.timer
systemctl daemon-reload
systemctl enable miro-cdt.service miro-cdt.timer
touch /var/lib/miro-cdt/state/force
flock -u 9
systemctl start miro-cdt.timer
systemctl start miro-cdt.service
python3 -I /usr/local/lib/miro-cdt/refresh-cdt.py --check'
