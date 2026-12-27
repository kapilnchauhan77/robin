#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external Swift test output directory}"
export SLOTS=2 SLOT_WAIT=43200
src=native/macos/Robin
if ! sed -n "/func openReviewDictation()/,/reviewDictation?.open()/p" "$src/Sources/App.swift" |
    grep -Fq "testMode: flags.testRun, listening: ears)"; then
  echo "FAIL: App must give the review panel the ordinary listener"
  exit 1
fi
if [[ ${1:-} == wiring ]]; then exit 0; fi
slot rtk proxy bash -ec '
  src=native/macos/Robin
  out=$(mktemp -d "$CARGO_TARGET_DIR/review-dictation.XXXXXX")
  trap '\''rm -rf -- "$out"'\'' EXIT
  HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" \
    rtk bypass swiftc -whole-module-optimization -Onone -parse-as-library -swift-version 6 -module-cache-path "$CARGO_TARGET_DIR/swift-cache" \
    -o "$out/tests" "$src"/Sources/{BarLogic,Contracts,Util,Tongues,VoiceLanguage,Vocabulary,Daemon,Ears,SpeechRefinement,LegacySpeech,ReviewDictation,ReviewDictationLegacyRecorder,ReviewDictationPanel,ReviewDictationRecorder}.swift \
    "$src/Tests/ReviewDictationTests.swift"
  tongues="$PWD/crates/robind/src/tongues.json"
  cd "$out"
  HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" ROBIN_SOCKET=fixture.sock ROBIN_TRACE=0 "$out/tests" "$tongues"
'
