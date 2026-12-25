#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../target/lab"
mkdir -p fixtures
cp oc23.zip fixtures/
cp "$HOME/Загрузки/opencart-3.0.5.0-rs.zip" fixtures/oc3.zip
cp "$HOME/Загрузки/opencart-4.1.0.3.zip" fixtures/oc4.zip
for pkg in requests idna urllib3 certifi asyncore asynchat pyftpdlib; do cp -r venv/lib/python*/site-packages/"$pkg" fixtures; done
mksquashfs fixtures cms.sqfs -quiet -noappend -no-progress -all-root -e __pycache__
