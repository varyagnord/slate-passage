#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
serial=${1:?emulator serial}
[[ $serial =~ ^emulator-[0-9]+$ ]]
device(){ adb -s "$serial" "$@"; }
[[ $(device shell getprop ro.kernel.qemu | tr -d '\r') == 1 ]]
test -s probe/build/preview/preview.json
./gradlew --offline :probe:assembleDebug
device install -r probe/build/outputs/apk/debug/probe-debug.apk
device shell am instrument -w ru.miro.terminal.debug/ru.miro.probe.PreviewTests |grep 'PASS valid + 20 rejected'
