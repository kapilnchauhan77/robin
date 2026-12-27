#!/bin/bash
set -euo pipefail

export SLOTS=2 SLOT_WAIT=43200
exec slot rtk proxy bash -ec '
    out=$(mktemp -d "${CARGO_TARGET_DIR:?}/open-shortcut-presets.XXXXXX")
    trap '\''rm -rf "$out"'\'' EXIT
    mkdir "$out/home"
    export HOME="$out/home" CFFIXED_USER_HOME="$out/home" TMPDIR="$out" ROBIN_SETTINGS="$out/home/settings.json" ROBIN_SOCKET="$out/none.sock"
    sources=()
    for path in native/macos/Robin/Sources/*.swift; do
        if [[ $path != */App.swift ]]; then sources+=("$path"); fi
    done
    /usr/bin/swiftc -j "$CARGO_BUILD_JOBS" -Onone -parse-as-library -swift-version 6 -target "$(/usr/bin/uname -m)-apple-macosx14.0" \
        -suppress-warnings -module-cache-path "$out/modules" \
        -o "$out/run" "${sources[@]}" native/macos/Robin/Tests/OpenShortcutPresetTests.swift
    "$out/run" "$@"
' bash "$@"
