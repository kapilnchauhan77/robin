#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external Swift test output directory}"
src=native/macos/Robin
out=$(mktemp -d "$CARGO_TARGET_DIR/review-dictation-legacy.XXXXXX")
trap 'rm -rf -- "$out"' EXIT
HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" \
  rtk bypass swiftc -whole-module-optimization -Onone -parse-as-library -swift-version 6 -module-cache-path "$out/module-cache" \
  -o "$out/tests" "$src"/Sources/{BarLogic,Contracts,Util,Tongues,VoiceLanguage,Vocabulary,Daemon,Ears,SpeechRefinement,LegacySpeech,ReviewDictation,ReviewDictationLegacyRecorder}.swift \
  "$src/Tests/ReviewDictationLegacyTests.swift"
cd "$out"
HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" ROBIN_TRACE=0 "$out/tests"
