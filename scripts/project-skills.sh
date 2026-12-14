#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
installer="${CODEX_HOME:-$HOME/.codex}/skills/.system/skill-installer/scripts/install-skill-from-github.py"
while read -r repo sha paths; do
  for path in $paths; do
    [[ -f ".agents/$path/SKILL.md" ]] && continue
    python3 "$installer" --repo "$repo" --ref "$sha" --dest .agents/skills --path "$path"
  done
done <.agents/sources.txt
