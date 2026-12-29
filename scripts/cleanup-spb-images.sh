#!/bin/bash
# Run locally after release checks. Dry run by default. Scope is fixed.
set -euo pipefail
case "${1:-}" in ""|--apply) ;; *) exit 2;; esac
live=$(ssh spb "podman image inspect -f '{{.Id}}' localhost/miropencart:spb")
[[ $live =~ ^[a-f0-9]{64}$ ]]
list=$(ssh spb 'podman images --no-trunc --format "{{.Repository}} {{.ID}}"')
ids=$(awk '$1=="localhost/miropencart" {print $2}' <<<"$list"|sort -u)
verified=()
for id in $ids; do
  [[ "$id" =~ ^sha256:[a-f0-9]{64}$ ]]
  if [[ "$(docker image inspect -f '{{.Id}}' "$id" 2>/dev/null)" != "$id" ]]; then
    echo "Missing local image, keeping on SPB: $id" >&2
    continue
  fi
  if [[ ${1:-} == --apply ]]; then
    docker tag "$id" "miropencart:archive-${id:7:16}"
  fi
  verified+=("${id#sha256:}")
done
(("${#verified[@]}">0))
[[ " ${verified[*]} " == *" $live "* ]]
ssh spb python3 -I /usr/local/lib/miro-retain.py "${@}" --archived "$live" "${verified[@]}"
