#!/usr/bin/env bash
# The tests of the command bar's logic (BarLogic.swift), compiled with the two files it reads and nothing else: seconds, not
# the minutes of scripts/test-swift.sh. Opens no window, takes no key and starts no app.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
S=native/macos/Robin
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" \
  $S/Sources/BarLogic.swift $S/Sources/Contracts.swift $S/Sources/Util.swift $S/Tests/BarLogicTests.swift $S/Tests/BarLogicMain.swift
"$OUT/tests"
