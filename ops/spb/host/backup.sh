#!/usr/bin/env bash
set -euo pipefail

umask 077
directory=/var/backups/miropencart/daily
install -d -m 0700 /var/backups/miropencart "$directory"
stage=$(mktemp -d "$directory/.backup.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

podman exec miropencart-db pg_dump -Fc -U miropencart --dbname=miropencart \
    --no-owner --no-acl > "$stage/postgres.dump"
podman exec -i miropencart-db pg_restore --list < "$stage/postgres.dump" > /dev/null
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
    sha256sum postgres.dump files.tar.gz config.tar.gz > SHA256SUMS
)
mv -T -- "$stage" "$directory/$(date -u +%Y%m%d-%H%M%S)"
find "$directory" -mindepth 1 -maxdepth 1 -regextype posix-extended -type d \
    -regex '.*/[0-9]{8}-[0-9]{6}' -mtime +13 -exec rm -rf -- {} +
