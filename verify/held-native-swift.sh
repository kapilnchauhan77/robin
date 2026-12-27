#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external target directory}"
root=$PWD
out=$(mktemp -d "$CARGO_TARGET_DIR/held.XXXXXX")
trap 'rm -rf -- "$out"' EXIT
mkdir -p "$out/home" "$CARGO_TARGET_DIR/held-swift-modules"
export HOME="$out/home" CFFIXED_USER_HOME="$out/home" TMPDIR="$out"
unset ROBIN_TRACE ROBIN_FINALIZE_MS ROBIN_FINALIZE_CMD_MS ROBIN_FINALIZE_QUIT_MS

src=native/macos/Robin
flags=(-swift-version 6 -whole-module-optimization -Onone -parse-as-library
       -module-cache-path "$CARGO_TARGET_DIR/held-swift-modules")
case "${1:-held}" in
    held|compatibility)
        sources=()
        for file in "$src"/Sources/*.swift; do
            if [[ "$file" != "$src/Sources/App.swift" ]]; then sources+=("$file"); fi
        done
        rtk proxy /usr/bin/swiftc "${flags[@]}" -D ROBIN_COMPATIBILITY_TESTS "${sources[@]}" \
            "$src/Tests/AppTests.swift" "$src/Tests/VoiceLanguageTests.swift" "$src/Tests/CompatibilityMain.swift" -o "$out/tests"
        cd "$out"
        export ROBIN_SOCKET=held.sock
        if [[ ${1:-held} == held ]]; then ./tests --held-only; else ./tests; fi
        ;;
    review)
        rtk proxy /usr/bin/swiftc "${flags[@]}" -o "$out/tests" \
            "$src"/Sources/{BarLogic,Contracts,Util,Tongues,VoiceLanguage,Vocabulary,Daemon,Ears,LegacySpeech,ReviewDictation,ReviewDictationPanel,ReviewDictationRecorder}.swift \
            "$src/Tests/ReviewDictationTests.swift"
        cd "$out"
        ROBIN_SOCKET=fixture.sock ./tests "$root/crates/robind/src/tongues.json"
        ;;
    typecheck)
        rtk proxy /usr/bin/swiftc "${flags[@]}" -typecheck "$src"/Sources/*.swift
        ;;
    *) exit 2 ;;
esac
