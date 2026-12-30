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
tar -C /var/lib/miropencart -czf "$stage/files.tar.gz" releases storage
monitor_settings=()
if [[ -f /var/lib/miropencart/monitor/settings.json ]]; then
    monitor_settings+=(var/lib/miropencart/monitor/settings.json)
fi
tar -C / -czf "$stage/config.tar.gz" \
    etc/miropencart etc/caddy/miropencart.caddy etc/caddy/miropencart-recovery.caddy \
    "${monitor_settings[@]}" var/lib/maddy/dkim_keys/miropencart.ru_mail.key
(
    cd "$stage"
    tar -tzf files.tar.gz > /dev/null
    tar -tzf config.tar.gz > /dev/null
    sha256sum postgres.dump files.tar.gz config.tar.gz > SHA256SUMS
)
mv -T -- "$stage" "$directory/$(date -u +%Y%m%d-%H%M%S)"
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
