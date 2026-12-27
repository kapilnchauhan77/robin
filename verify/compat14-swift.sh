#!/bin/bash
set -euo pipefail
: "${CARGO_TARGET_DIR:?Set CARGO_TARGET_DIR to the assigned external target directory}"
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export TMPDIR="$CARGO_TARGET_DIR/tmp/"
mkdir -p "$TMPDIR" "$CARGO_TARGET_DIR/cache"
run=$(mktemp -d "$TMPDIR/c.XXXXXX")
trap 'rm -rf "$run"' EXIT
mkdir "$run/home"
export SLOT_DIR="${SLOT_DIR:-$HOME/.cache/slots}"
export ROBIN_SOCKET="$run/s" HOME="$run/home" CFFIXED_USER_HOME="$run/home"
unset ROBIN_TRACE
sdk=$(rtk proxy /usr/bin/xcrun --sdk macosx26.5 --show-sdk-path)
source_dir=native/macos/Robin/Sources
test_dir=native/macos/Robin/Tests
sources=()
for source in "$source_dir"/*.swift; do
    if [[ "$source" != "$source_dir/App.swift" ]]; then sources+=("$source"); fi
done
export SLOTS=2 SLOT_WAIT=43200
set -x
case "${1:-behavior}" in
    behavior)
        slot rtk proxy /usr/bin/swiftc -parse-as-library -swift-version 6 -sdk "$sdk" \
            -target arm64-apple-macosx26.0 -module-cache-path "$CARGO_TARGET_DIR/cache" \
            -whole-module-optimization -D ROBIN_COMPATIBILITY_TESTS "${sources[@]}" \
            "$test_dir/AppTests.swift" "$test_dir/VoiceLanguageTests.swift" "$test_dir/CompatibilityMain.swift" -o "$run/test"
        "$run/test"
        ;;
    typecheck)
        slot rtk proxy bash -ec '
            set -x
            for target in x86_64-apple-macosx14.0 arm64-apple-macosx14.0 arm64-apple-macosx26.0; do
                rtk proxy /usr/bin/swiftc -typecheck -parse-as-library -swift-version 6 -sdk "$1" -target "$target" \
                    -module-cache-path "$CARGO_TARGET_DIR/cache" -whole-module-optimization native/macos/Robin/Sources/*.swift
            done
        ' _ "$sdk"
        ;;
    *) exit 2 ;;
esac
