#!/usr/bin/env bash
# Only the mark-under-the-bar tests (markReturnTests in native/macos/Robin/Tests/BarTests.swift). The suite's own main is
# copied with one line added in front of its test list, so every other test is compiled but not run. Opens no window,
# watches no mouse and reads nothing of whoever runs this.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
T=native/macos/Robin/Tests
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
awk '/^        shortcutsFollowTheLayout\(\)$/ && !done { print "        markReturnTests(); print(failed == 0 ? \"ok\" : \"\\(failed) failed\"); exit(failed == 0 ? 0 : 1)"; done = 1 } { print }' "$T/Tests.swift" > "$OUT/Tests.swift"
grep -q 'markReturnTests()' "$OUT/Tests.swift" || { echo "Tests.swift main changed: nothing was run"; exit 2; }
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" "${SRC[@]}" "$OUT/Tests.swift" \
  $T/SettingsFileTests.swift $T/SettingsTests.swift $T/ProviderTests.swift $T/ContractTests.swift $T/DotTests.swift $T/HandsTests.swift \
  $T/ReadingTests.swift $T/SettleTests.swift $T/OpenerTests.swift $T/InkTests.swift $T/PauseTests.swift $T/BarLogicTests.swift $T/BarTests.swift
mkdir "$OUT/home"
HOME="$OUT/home" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/home/settings.json" "$OUT/tests"
