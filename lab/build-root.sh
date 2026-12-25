#!/bin/bash
# Build on an isolated builder. No site files or server credentials enter the guest.
set -euo pipefail
cd "$(dirname "$0")/.."
dest=$PWD/target/lab
mkdir -p "$dest"
docker image inspect miro-lab-root:v42 >/dev/null 2>&1 || docker build -t miro-lab-root:v42 lab
tmp=$(mktemp -d "$dest/root.XXXXXX")
trap 'sudo find "$tmp" -depth -delete' EXIT
for spec in 23:oc-2-3-0-2-4-php7-4-apache 3:oc-3-0-3-9-php8-1-apache 4:oc-4-1-0-3-php8-4-apache; do
  dir="$tmp/php${spec%:*}"
  mkdir -p "$dir"
  docker run --rm --network none --entrypoint sh "${spec#*:}" -ec '
   set -- /usr/local/bin/php /usr/local/lib/php/extensions/*/*.so
   tar chf - "$@" /usr/local/etc/php/conf.d $(ldd "$@" | awk '"'"'$1 ~ /^\// && NF>1 {print $1} $3 ~ /^\// {print $3}'"'"'|sort -u)
  ' | tar xf - -C "$dir"
  find "$dir" -name '*xdebug*' -delete
  mkdir -p "$dir"/{etc,tmp,dev,shop,proc}
  printf '127.0.0.1 localhost\n' > "$dir/etc/hosts"
  printf 'memory_limit=192M\nmax_execution_time=35\nupload_max_filesize=40M\npost_max_size=44M\ndisplay_errors=Off\nlog_errors=On\nerror_log=/tmp/php.log\n' > "$dir/usr/local/etc/php/conf.d/zz-lab.ini"
done
id=$(docker create miro-lab-root:v42)
docker export "$id" | sudo tar xf - -C "$tmp" --exclude='usr/share/doc' --exclude='var/cache/apt' --exclude='usr/share/locale' --exclude='usr/share/man'
docker rm "$id" >/dev/null
sudo cp "$tmp"/boot/vmlinuz-* "$dest/linux"
sudo chmod 644 "$dest/linux"
sudo mkdir -p "$tmp/initfs"/{bin,dev,new,sys,proc}
sudo cp "$tmp/bin/busybox" "$tmp/initfs/bin/"
sudo cp lab/init "$tmp/initfs/init"
sudo chmod +x "$tmp/initfs/init"
for mod in virtio_pci virtio_blk virtio_console squashfs overlay; do
 sudo chroot "$tmp" modprobe --show-depends -S "$(basename "$(ls -d "$tmp"/lib/modules/*|head -1)")" "$mod" |awk '/^insmod/{print $2}'
done |awk '!seen[$1]++'|while read -r m; do
  case "$m" in *.xz) xzcat "$tmp$m";; *.zst) zstdcat "$tmp$m";; *) cat "$tmp$m";; esac |sudo tee "$tmp/initfs/$(printf '%04d' "$(ls "$tmp/initfs"|wc -l)").ko" >/dev/null
done
(cd "$tmp/initfs"; find .|cpio --quiet -H newc -o|gzip -1 > "$dest/boot.gz")
sudo mksquashfs "$tmp" "$dest/os.sqfs" -noappend -no-progress -all-root -comp zstd -Xcompression-level 9 -e boot initfs usr/lib/modules
