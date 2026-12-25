#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
dest=target/lab
host=${LAB_SSH_HOST:-red}
[[ "$host" == red || "$host" == blue ]] || exit 2
opts=(-o ControlMaster=auto -o ControlPersist=15m -o "ControlPath=${LAB_SSH_SOCKET:-$HOME/.ssh/miro42-%C}" -o BatchMode=yes -o ConnectTimeout=35)
ssh "${opts[@]}" "$host" 'test -c /dev/kvm && sudo -n bash -ec '\''id mirolab >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin mirolab
install -d -o root -g mirolab -m 0750 /var/lib/miro-lab
test "$(df -Pk /var/lib/miro-lab|awk "END {print \$4}")" -gt 2600000'\'''
for name in linux boot.gz os.sqfs cms.sqfs vm-run; do
 path="$dest/$name"; mode=644; dst="/var/lib/miro-lab/$name"
 if [[ "$name" == vm-run ]]; then path=lab/vm-run; mode=755; dst=/usr/local/sbin/miro-lab-run; fi
 hash=$(sha256sum "$path"|cut -d' ' -f1)
 if ssh "${opts[@]}" "$host" "sudo -n sha256sum '$dst' 2>/dev/null"|grep -q "^$hash ";then continue;fi
 ssh "${opts[@]}" "$host" "sudo -n bash -ec 'umask 077; cat > $dst.next; sha256sum $dst.next|grep -q ^$hash; chmod $mode $dst.next; mv $dst.next $dst'" <"$path"
done
if [[ "$host" == red ]]; then
  tar -C lab/systemd -cf - miro-lab.socket miro-lab@.service miro-lab-submit | ssh "${opts[@]}" "$host" 'set -eu
    d=$(mktemp -d)
    tar -xf - -C "$d"
    sudo -n install -m644 "$d/miro-lab.socket" "$d/miro-lab@.service" /etc/systemd/system/
    sudo -n install -m755 "$d/miro-lab-submit" /usr/local/sbin/
    rm "$d/miro-lab.socket" "$d/miro-lab@.service" "$d/miro-lab-submit"
    rmdir "$d"
    sudo -n systemctl daemon-reload
    sudo -n systemctl enable --now miro-lab.socket'
fi
