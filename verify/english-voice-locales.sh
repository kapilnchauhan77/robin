#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set the assigned target directory on Elements}"
: "${TMPDIR:?Set the temporary directory on Elements}"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
sources=()
for path in native/macos/Robin/Sources/*.swift; do
  if [[ "$path" != */App.swift ]]; then sources+=("$path"); fi
done
/usr/bin/swiftc -whole-module-optimization -Onone -parse-as-library -swift-version 6 -suppress-warnings \
  -module-cache-path "$CARGO_TARGET_DIR/swift-modules" -o "$out/tests" \
  "${sources[@]}" native/macos/Robin/Tests/VoiceLanguageTests.swift verify/english-voice-locales.swift
env -i PATH=/usr/bin:/bin HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$TMPDIR" \
  ROBIN_SOCKET="$out/none.sock" ROBIN_ENGLISH_TEST_HOME="$out" "$out/tests"
