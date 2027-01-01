#!/usr/bin/env bash
set -euo pipefail

umask 077
directory=/var/backups/miropencart/daily
install -d -m 0700 /var/backups/miropencart "$directory"
# Serialize daily publication / expiry with the verified pull from the operator's PC.
exec 8<"$directory"
flock -w 300 8
stage=$(mktemp -d "$directory/.backup.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

podman exec miropencart-db pg_dump -Fc -U miropencart --dbname=miropencart \
    --no-owner --no-acl > "$stage/postgres.dump"
podman exec -i miropencart-db pg_restore --exit-on-error -f /dev/null < "$stage/postgres.dump"
stamp=$(date -u +%Y%m%d-%H%M%S)
test ! -e "$directory/$stamp"
repository=/var/backups/miropencart/files-restic
credentials=/etc/miropencart-backup
if [[ -e "$repository" || -e "$credentials" ]]; then
    # Once enrolled, missing keys or a substituted repository must stop the run.
    [[ ! -L "$repository" && ! -L "$credentials" ]]
    [[ $(stat -c '%u:%a' "$repository") == 0:700 && $(stat -c '%u:%a' "$credentials") == 0:700 ]]
    [[ $(stat -c '%u:%a:%h' "$credentials/password") == 0:600:1 ]]
    export GOMAXPROCS=1 GOMEMLIMIT=190MiB
    unset RESTIC_REPOSITORY_FILE RESTIC_PASSWORD RESTIC_PASSWORD_COMMAND
    export RESTIC_REPOSITORY="$repository" RESTIC_PASSWORD_FILE="$credentials/password"
    export RESTIC_CACHE_DIR="$stage/cache" TMPDIR="$stage"
    expected=$(cat "$credentials/repository")
    [[ "$expected" =~ ^[0-9a-f]{64}$ ]]
    [[ $(restic cat config | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["id"])') == "$expected" ]]
    # The daily directory is exclusively locked, including against a workstation
    # pull. Recover stale Restic leases left by an interrupted local reader.
    restic unlock -q
    # Do not compress before chunking. An unsuccessful tar must fail the whole job.
    restic backup -q --tag "daily-$stamp" --stdin-filename files.tar --stdin-from-command -- \
        tar --sort=name -C /var/lib/miropencart -cf - releases storage
    snapshot=$(restic snapshots --json --tag "daily-$stamp" | python3 -Ic 'import json,sys; s,=json.load(sys.stdin);print(s["id"])')
    [[ "$snapshot" =~ ^[0-9a-f]{64}$ ]]
    # Read the restored tar, never stage another full copy on this disk.
    restic dump "$snapshot" files.tar | python3 -Ic '
import hashlib,sys,subprocess
h=hashlib.sha256()
size=0
with subprocess.Popen(["tar","-itf","-"],stdin=subprocess.PIPE,stdout=subprocess.DEVNULL) as reader:
    while block:=sys.stdin.buffer.read(1<<20):
        h.update(block)
        size+=len(block)
        reader.stdin.write(block)
    reader.stdin.close()
    if reader.wait() or not size:
        sys.exit("invalid file snapshot")
print(sys.argv[1],size,h.hexdigest())' "$snapshot" > "$stage/files.restic"
    restic check --read-data -q
    # Only chunks without a live snapshot may be reclaimed. Never forget by age.
    if (( $(df -B1 --output=avail "$directory" | tail -1) > 1073741824 )); then
        restic prune -q --max-repack-size 128M --max-unused 1%
    fi
    rm -rf -- "$stage/cache"
    unset TMPDIR RESTIC_CACHE_DIR
    payload=files.restic
else
    tar -C /var/lib/miropencart -czf "$stage/files.tar.gz" releases storage
    tar -tzf "$stage/files.tar.gz" > /dev/null
    payload=files.tar.gz
fi
monitor_settings=()
if [[ -f /var/lib/miropencart/monitor/settings.json ]]; then
    monitor_settings+=(var/lib/miropencart/monitor/settings.json)
fi
tar -C / -czf "$stage/config.tar.gz" \
    etc/miropencart etc/caddy/miropencart.caddy etc/caddy/miropencart-recovery.caddy \
    "${monitor_settings[@]}" var/lib/maddy/dkim_keys/miropencart.ru_mail.key
(
    cd "$stage"
    tar -tzf config.tar.gz > /dev/null
    sha256sum postgres.dump "$payload" config.tar.gz > SHA256SUMS
    [[ $(find . -mindepth 1 -maxdepth 1 -printf x) == xxxx ]]
)
mv -T -- "$stage" "$directory/$stamp"
# Enrolled hosts expire sets only through the verified workstation pull.
if [[ $payload == files.restic ]]; then exit 0; fi
# Keep the existing 14-day fallback for offline workstations. A long pause
# must not expire the last five points. Operate only on complete flat sets.
export LC_ALL=C
shopt -s nullglob
snapshots=("$directory"/????????-??????)
valid=0
for ((i=${#snapshots[@]}-1; i>=0; --i)); do
    d=${snapshots[i]}
    [[ ${d##*/} =~ ^[0-9]{8}-[0-9]{6}$ && -d $d && ! -L $d && -O $d ]] || continue
    for name in postgres.dump files.tar.gz config.tar.gz SHA256SUMS; do
        [[ -s $d/$name && -f $d/$name && ! -L $d/$name && -O $d/$name ]] || continue 2
    done
    if (( valid < 5 )); then
        (cd "$d" && sha256sum postgres.dump files.tar.gz config.tar.gz | cmp -s SHA256SUMS -)
        valid=$((valid+1))
    elif [[ -n $(find "$d" -maxdepth 0 -mtime +13 -print) ]]; then
        [[ $(find "$d" -mindepth 1 -maxdepth 1 -printf x) == xxxx ]] || continue
        rm -- "$d/postgres.dump" "$d/files.tar.gz" "$d/config.tar.gz" "$d/SHA256SUMS"
        rmdir -- "$d"
    fi
done
