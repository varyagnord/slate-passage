#!/bin/bash
set -euo pipefail
export PATH=/usr/local/sbin:/usr/sbin:/usr/bin:/bin:/sbin HOME=/tmp LANG=C.UTF-8 PYTHONDONTWRITEBYTECODE=1
trap 'busybox poweroff -f' EXIT
mkdir -p /dev/shm
mount -t tmpfs -o size=160M tmpfs /dev/shm
echo "127.0.0.1 localhost lab" >/etc/hosts
echo lab >/proc/sys/kernel/hostname
ip link set lo up
test "$(ls /sys/class/net)" = lo
mkdir -p /run/mysqld /tmp/data /tmp/results
cd /run/job
mkdir -p /run/cms
mount -t squashfs -o ro /dev/vdc /run/cms
export PYTHONPATH=/run/cms
echo "LAB boot $(uname -r) $(ls /dev/vport*)"
mariadb-install-db --no-defaults --datadir=/tmp/data --user=root --skip-test-db --force >/tmp/initlog 2>&1 || { tail /tmp/initlog; exit 1; }
mariadbd --no-defaults --user=root --datadir=/tmp/data --socket=/run/mysqld/mysqld.sock --bind-address=127.0.0.1 --innodb-buffer-pool-size=64M --innodb-log-file-size=16M --innodb-flush-log-at-trx-commit=2 --skip-log-bin --sql-mode='' >/tmp/sql.log 2>&1 &
for i in {1..100}; do mariadb -e 'select 1' >/dev/null 2>&1 && break; sleep .1; done
mariadb -e "CREATE DATABASE shop; CREATE USER 'shop'@'127.0.0.1' IDENTIFIED BY 'LocalShopQA'; GRANT ALL ON shop.* TO 'shop'@'127.0.0.1'" || { tail /tmp/sql.log; exit 1; }
if test -f /run/job/check.py; then
 python3 -u /run/job/check.py
else
 for x in 23 3 4; do chroot /php$x /usr/local/bin/php -v |head -1; done
 echo boot >/tmp/results/ok
fi
tar -C /tmp/results -cf /dev/vport0p1 .
echo 'LAB done'
