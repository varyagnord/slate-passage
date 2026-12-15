#!/usr/bin/env bash
set -euo pipefail
serial=${1:-emulator-5576}
[[ $serial =~ ^emulator-[0-9]+$ ]]
device(){ adb -s "$serial" "$@"; }
[[ $(device shell getprop ro.kernel.qemu | tr -d '\r') == 1 ]]
./gradlew :assembleDebug :assembleDebugAndroidTest
device install -r build/outputs/apk/debug/MiroFiscal-debug.apk
device install -r build/outputs/apk/androidTest/debug/*-androidTest.apk
run(){ device shell am instrument -w -e mode "$1" -e point "$2" ru.miro.fiscal.lab.test/ru.miro.fiscal.LabTests; }
expect(){ local log; log=$(run "$1" "$2"); echo "$log"; grep -q "report=PASS $1 $2" <<< "$log"; }
expect suite RESERVED
expect stress RESERVED
for p in RESERVED ARMED ISSUED STORED RECEIVED; do
  crash=$(run kill "$p" || true)
  grep -Ei 'crash|died' <<< "$crash" || { echo "$crash"; exit 1; }
  expect recover "$p"
done
