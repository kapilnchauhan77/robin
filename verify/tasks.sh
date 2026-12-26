#!/usr/bin/env bash
# The tests of the Tasks tab alone (ROBIN_ONLY=tasks): one compile of the app sources and the test files, then
# native/macos/Robin/Tests/TasksTests.swift. apps.md, settings.json and every other file are in a temporary home, robind is
# played by the test, no window opens and no network is used. The ledger rows tasks-* run this.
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
  $T/PauseTests.swift $T/BarLogicTests.swift $T/BarTests.swift
# ROBIN_KEEP_BIN=<path> keeps the test program, for the pictures of verify/tasks-ui/shots.sh.
[ -z "${ROBIN_KEEP_BIN:-}" ] || cp "$OUT/tests" "$ROBIN_KEEP_BIN"
mkdir "$OUT/home"
HOME="$OUT/home" CFFIXED_USER_HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" ROBIN_ONLY=tasks "$OUT/tests"
