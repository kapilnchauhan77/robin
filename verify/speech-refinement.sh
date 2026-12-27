#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?Set the assigned target directory}"
out=$(mktemp -d "$CARGO_TARGET_DIR/rv.XXXXXX")
trap 'rm -rf "$out"' EXIT
sources=()
for path in native/macos/Robin/Sources/*.swift; do
    if [[ "$path" != */App.swift ]]; then sources+=("$path"); fi
done
sdk=$(rtk proxy /usr/bin/xcrun --sdk macosx26.5 --show-sdk-path)
SLOTS=2 SLOT_WAIT=43200 slot rtk proxy /usr/bin/swiftc -sdk "$sdk" -target arm64-apple-macosx26.0 -whole-module-optimization -Onone \
    -parse-as-library -swift-version 6 -D ROBIN_COMPATIBILITY_TESTS \
    -module-cache-path "$CARGO_TARGET_DIR/cache" -o "$out/check" "${sources[@]}" \
    native/macos/Robin/Tests/{AppTests,VoiceLanguageTests,CompatibilityMain}.swift
env -i PATH=/usr/bin:/bin HOME="$out" CFFIXED_USER_HOME="$out" TMPDIR="$out" \
    ROBIN_SOCKET="$out/s" ROBIN_SETTINGS="$out/settings.json" ROBIN_FINALIZE_MS=600 ROBIN_TRACE=1 \
    "$out/check" --speech-refinement 2>"$out/log"
if rg -qi 'Parvati|meeting starts' "$out/log"; then
    echo "FAIL: speech text reached the diagnostic log"
    exit 1
fi
