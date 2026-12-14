#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
dir="${XDG_STATE_HOME:-$HOME/.local/state}/miro-stage"
mkdir -p "$dir"
if [[ ! -e "$dir/settings" ]]; then
 (set -C; printf 'STAGE_DB_PASSWORD=%s\nSTAGE_KEY=%s\n' "$(openssl rand -hex 32)" "$(openssl rand -base64 32 | tr '/+' '_-' | cut -c1-43)" >"$dir/settings")
fi
export STAGE_IMAGE="${STAGE_IMAGE:-miropencart:stage}"
unset STAGE_DB_PASSWORD STAGE_KEY
exec docker compose --env-file "$dir/settings" -f compose.stage.yml "$@"
