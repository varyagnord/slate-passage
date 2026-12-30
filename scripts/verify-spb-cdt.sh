#!/usr/bin/env bash
# Gate the release on the expected Docker image, not just the previously verified site.
set -euo pipefail
expected=$(docker image inspect --format '{{.Id}}' "${1:?pass the deployed local image}")
[[ $expected =~ ^sha256:[a-f0-9]{64}$ ]]
ssh -T spb "set -eu
systemctl is-enabled --quiet miro-cdt.service
systemctl is-active --quiet miro-cdt.timer
if ! python3 -I /usr/local/lib/miro-cdt/refresh-cdt.py --check; then
    systemctl start miro-cdt.service
    python3 -I /usr/local/lib/miro-cdt/refresh-cdt.py --check
fi
test \"\$(podman inspect -f '{{.Image}}' miropencart)\" = '${expected#sha256:}'"
node "$(dirname "$0")/tests/cache-browser.cjs"
node "$(dirname "$0")/tests/cache-replacement.cjs"
