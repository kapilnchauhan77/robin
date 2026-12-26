#!/usr/bin/env bash
# The tests of the voice language (VoiceLanguage.swift, Tongues.swift, VoiceChoice.swift, Vocabulary.swift), compiled with the files
# they read and nothing else: no window, no microphone, no model, no download and no app. scripts/test-app.sh runs the same tests.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
S=native/macos/Robin
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/tests" \
  $S/Sources/Tongues.swift $S/Sources/VoiceLanguage.swift $S/Sources/VoiceChoice.swift $S/Sources/Vocabulary.swift $S/Sources/Util.swift \
  $S/Tests/VoiceLanguageTests.swift $S/Tests/VoiceLanguageMain.swift
HOME="$OUT" "$OUT/tests"
