#!/usr/bin/env bash
# The tests of what the Status tab sets up besides the providers (ROBIN_ONLY=status): the path of the Claude and Codex
# programs, and "Your dot" with Try it and the test email. One compile of the app sources and the test files, then
# native/macos/Robin/Tests/StatusSetupTests.swift. robind, Mail, ChatGPT and every link are fakes in the test: no program
# runs, no link opens, no window opens and no real home, Keychain or network is used. The ledger rows status-* run this.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
T=native/macos/Robin/Tests
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" "${SRC[@]}" \
  $T/Tests.swift $T/SettingsFileTests.swift $T/SettingsTests.swift $T/ProviderTests.swift $T/ContractTests.swift $T/DotTests.swift \
  $T/HandsTests.swift $T/ReadingTests.swift $T/SettleTests.swift $T/OpenerTests.swift $T/InkTests.swift \
  $T/PauseTests.swift $T/BarLogicTests.swift $T/BarTests.swift $T/StatusSetupTests.swift
# ROBIN_KEEP_BIN=<path> keeps the test program, for the offscreen pictures.
[ -z "${ROBIN_KEEP_BIN:-}" ] || cp "$OUT/tests" "$ROBIN_KEEP_BIN"
mkdir "$OUT/home"
HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" ROBIN_ONLY=status "$OUT/tests"
