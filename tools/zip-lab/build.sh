#!/bin/bash
set -eu
cd "$(dirname "$0")"
RUSTFLAGS='' cargo build --locked --release --target wasm32-unknown-unknown
file=target/wasm32-unknown-unknown/release/miro_zip_lab.wasm
digest=$(sha256sum "$file" | cut -d' ' -f1)
mkdir -p target/cache
cp -n "$file" "target/cache/$digest.wasm"
printf '%s\n' "$digest" >target/cache/current
