#!/usr/bin/env bash
# Builds and runs the Swift app's logic tests (native/macos/Robin/Tests). No window, microphone or daemon is used.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
swiftc -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/app-tests" \
  $(ls native/macos/Robin/Sources/*.swift | grep -v '/App.swift$') native/macos/Robin/Tests/AppTests.swift native/macos/Robin/Tests/VoiceLanguageTests.swift
ROBIN_SOCKET="$OUT/none.sock" "$OUT/app-tests"
