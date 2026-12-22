#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
installer="${CODEX_HOME:-$HOME/.codex}/skills/.system/skill-installer/scripts/install-skill-from-github.py"
while read -r repo sha paths; do
  for path in $paths; do
    # The installer uses the last path component even for nested plugin paths.
    [[ -f ".agents/skills/${path##*/}/SKILL.md" ]] && continue
    python3 "$installer" --repo "$repo" --ref "$sha" --dest .agents/skills --path "$path"
  done
done <.agents/sources.txt

sha256sum --check .agents/local-skills.sha256
