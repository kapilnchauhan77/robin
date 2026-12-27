#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external Swift test output directory}"
export SLOTS=2 SLOT_WAIT=43200
slot rtk proxy bash -ec '
  src=native/macos/Robin
  out=$(mktemp -d "$CARGO_TARGET_DIR/review-dictation-use.XXXXXX")
  trap '\''rm -rf -- "$out"'\'' EXIT
  HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" \
    rtk bypass swiftc -whole-module-optimization -Onone -parse-as-library -swift-version 6 -module-cache-path "$CARGO_TARGET_DIR/swift-cache" \
    -o "$out/tests" "$src"/Sources/{BarLogic,Contracts,Util,Tongues,VoiceLanguage,Vocabulary,Daemon,Ears,SpeechRefinement,LegacySpeech,ReviewDictation,ReviewDictationLegacyRecorder,ReviewDictationPanel,ReviewDictationRecorder}.swift \
    "$src/Tests/ReviewDictationUseTests.swift"
  HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" "$out/tests"
'
