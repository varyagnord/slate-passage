#!/usr/bin/env bash
# The SDK is used only in an isolated copy. No USB device is accepted.
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(realpath "${1:?vendor AIDL directory}")
serial=${2:?emulator serial}
[[ $serial =~ ^emulator-[0-9]+$ ]]
[[ $(adb -s "$serial" shell getprop ro.kernel.qemu | tr -d '\r') == 1 ]]
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
tar --exclude=.gradle --exclude=build --exclude=.git -cf - gradle gradlew build.gradle settings.gradle probe scripts | tar -xf - -C "$tmp"
mkdir -p "$tmp/probe/build/preview"
cp probe/build/preview/preview.json "$tmp/probe/build/preview/"
cp "$sdk"/I*.aidl "$tmp/probe/src/main/aidl/com/multisoft/drivers/fiscalcore/"
cp stand/*.java "$tmp/probe/src/debug/java/ru/miro/probe/"
cd "$tmp"
sed -i '/EngineTests.run/a\            DriverTests.run(getContext());' probe/src/debug/java/ru/miro/probe/PreviewTests.java
if [[ ${WIRE_TEST:-0} == 1 ]]; then
    sed -i '/<application/i\    <uses-permission android:name="android.permission.INTERNET"/>' probe/src/main/AndroidManifest.xml
    sed -i 's/usesCleartextTraffic="false"/usesCleartextTraffic="true"/' probe/src/main/AndroidManifest.xml
    sed -i '/DriverTests.run/a\            WireTests.run(getContext());' probe/src/debug/java/ru/miro/probe/PreviewTests.java
fi
./scripts/test-preview.sh "$serial"
