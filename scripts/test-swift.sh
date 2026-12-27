#!/usr/bin/env bash
# All unit tests of the Swift app. First the pure parts (native/macos/Robin/Tests/Tests.swift, compiled with every
# source but App.swift, the app's entry point), then scripts/test-app.sh. Starts no app.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" "${SRC[@]}" \
  native/macos/Robin/Tests/Tests.swift native/macos/Robin/Tests/SettingsFileTests.swift native/macos/Robin/Tests/SettingsTests.swift native/macos/Robin/Tests/TasksTests.swift native/macos/Robin/Tests/ProviderTests.swift \
  native/macos/Robin/Tests/ContractTests.swift native/macos/Robin/Tests/DotTests.swift native/macos/Robin/Tests/HandsTests.swift \
  native/macos/Robin/Tests/ReadingTests.swift native/macos/Robin/Tests/SettleTests.swift native/macos/Robin/Tests/OpenerTests.swift native/macos/Robin/Tests/InkTests.swift native/macos/Robin/Tests/PauseTests.swift \
  native/macos/Robin/Tests/BarLogicTests.swift native/macos/Robin/Tests/BarTests.swift native/macos/Robin/Tests/BarPlaceTests.swift native/macos/Robin/Tests/StatusSetupTests.swift
# A home and a socket of their own: no test may reach the files or the robind of whoever runs this.
mkdir "$OUT/home"
unset ROBIN_ONLY
case "${1:-}" in
  --bar|--dot|--settle|--status|--tasks|--providers|--mark|--choice) export ROBIN_ONLY="${1#--}" ;;
esac
if [ -n "${ROBIN_ONLY:-}" ] && [ -n "${ROBIN_KEEP_BIN:-}" ]; then
  cp "$OUT/tests" "$ROBIN_KEEP_BIN"
fi
HOME="$OUT/home" CFFIXED_USER_HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" "$OUT/tests"
if [ -z "${ROBIN_ONLY:-}" ]; then scripts/test-app.sh; fi
