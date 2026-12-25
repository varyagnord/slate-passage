#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../target/lab"
mkdir -p fixtures
docker run --network host --rm --entrypoint sh oc-2-3-0-2-4-php7-4-apache -ec '
apt-get update >&2
cd /tmp
mkdir -p fixtures
apt-get install -y --no-install-recommends libmcrypt-dev >&2
curl -fsSL --retry 2 https://pecl.php.net/get/mcrypt-1.0.5.tgz | tar xz
(cd mcrypt-1.0.5;phpize; ./configure;make -j2) >&2
cp mcrypt-1.0.5/modules/mcrypt.so /tmp/
cp -L $(ldd mcrypt.so | awk "\$1==\"libmcrypt.so.4\"{print \$3}") /tmp/
LD_LIBRARY_PATH=/tmp php -d extension=/tmp/mcrypt.so -r "exit(extension_loaded(\"mcrypt\") ? 0 : 1);"
tar cf - mcrypt.so libmcrypt.so.4' | tar xf - -C fixtures
