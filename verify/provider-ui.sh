#!/usr/bin/env bash
# The tests of the provider sheet alone (ROBIN_ONLY=providers): one compile of the app sources and the test files, then
# native/macos/Robin/Tests/ProviderTests.swift. The Keychain is a fake, robind is played by the test, no window opens and
# no network or real home is used. The ledger rows provider-* run this.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
T=native/macos/Robin/Tests
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" "${SRC[@]}" \
  $T/Tests.swift $T/SettingsFileTests.swift $T/SettingsTests.swift $T/TasksTests.swift $T/ProviderTests.swift $T/ContractTests.swift $T/DotTests.swift \
  $T/HandsTests.swift $T/ReadingTests.swift $T/SettleTests.swift $T/OpenerTests.swift $T/InkTests.swift \
  $T/PauseTests.swift $T/BarLogicTests.swift $T/BarTests.swift $T/StatusSetupTests.swift
# ROBIN_KEEP_BIN=<path> keeps the test program, for the pictures of verify/provider-ui/shots.sh.
[ -z "${ROBIN_KEEP_BIN:-}" ] || cp "$OUT/tests" "$ROBIN_KEEP_BIN"
mkdir "$OUT/home"
HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" ROBIN_ONLY=providers "$OUT/tests"
