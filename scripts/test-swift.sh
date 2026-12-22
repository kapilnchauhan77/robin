#!/usr/bin/env bash
# Unit tests for the Swift app's pure parts: keys, approval keys, line breaks, speech end, skill arguments.
# Compiles every source but App.swift (the app's entry point) with native/macos/Robin/Tests/Tests.swift. Starts no app.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" "${SRC[@]}" native/macos/Robin/Tests/Tests.swift
"$OUT/tests"
