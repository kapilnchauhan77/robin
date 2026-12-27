#!/bin/bash
set -euo pipefail

export SLOTS=2 SLOT_WAIT=43200 SLOT_DIR="${SLOT_DIR:-$HOME/.cache/slots}"
exec slot rtk proxy bash -ec '
    out=$(mktemp -d "${CARGO_TARGET_DIR:?}/tab-focus-swift.XXXXXX")
    trap '\''rm -rf "$out"'\'' EXIT
    mkdir "$out/home"
    export HOME="$out/home" CFFIXED_USER_HOME="$out/home" ROBIN_SOCKET="$out/none.sock"
    sources=()
    for path in native/macos/Robin/Sources/*.swift; do
        if [[ $path != */App.swift ]]; then sources+=("$path"); fi
    done
    /usr/bin/swiftc -j "$CARGO_BUILD_JOBS" -Onone -parse-as-library -swift-version 6 -suppress-warnings -module-cache-path "$out/modules" \
        -o "$out/run" "${sources[@]}" native/macos/Robin/Tests/TabFocusCaptureTests.swift
    "$out/run"
'
