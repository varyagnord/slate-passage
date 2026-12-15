#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
k="$HOME/.config/miro-fiscal"
sdk="${ANDROID_HOME:?}/build-tools/36.0.0"
test -s probe/build/preview/preview.json
./gradlew --offline :probe:lintRelease :probe:assembleRelease
python3 probe/check_abi.py "${1:?Full generated SDK IFiscalCore.java}"
apk=probe/build/terminal.apk
"$sdk/zipalign" -f -p 4 probe/build/outputs/apk/release/probe-release-unsigned.apk probe/build/aligned.apk
"$sdk/apksigner" sign --ks "$k/release.p12" --ks-pass file:"$k/pass" --ks-key-alias terminal --out "$apk" probe/build/aligned.apk
"$sdk/apksigner" verify --verbose "$apk"
"$sdk/aapt" dump permissions "$apk"
sha256sum "$apk"
