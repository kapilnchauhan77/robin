#!/usr/bin/env bash
# The settings window's model and the real link to robind (native/macos/Robin/Sources) against a real debug robind, on a
# made-up home with fake AIs (native/macos/Robin/Tests/joint_ai.py). Opens no window, no browser, no microphone.
# Usage: scripts/test-joint.sh <folder with a debug robind and robin-hook> [C2 C3 …]
set -euo pipefail
BIN=$(cd "${1:-target/debug}" && pwd)
shift || true
cd "$(dirname "$0")/.."
# A socket path has room for 103 bytes. Without the link /tmp in it, robin-hook sees that it is in ~/Applications.
H=$(mktemp -d /private/tmp/rjXXXXXX)
trap 'rm -rf "$H"' EXIT
APP="$H/Applications/Robin.app/Contents/MacOS"
mkdir -p "$APP" "$H/Library/Application Support/Robin" "$H/Robin" "$H/assets"
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$APP/joint" "${SRC[@]}" native/macos/Robin/Tests/JointTests.swift
cp "$BIN/robind" "$BIN/robin-hook" "$APP/"
for ai in codex claude; do cp native/macos/Robin/Tests/joint_ai.py "$H/$ai"; chmod 755 "$H/$ai"; done
printf '#!/bin/sh\necho %s\n' 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef > "$H/security"
chmod 755 "$H/security"
echo '<!doctype html>' > "$H/assets/index.html"
status=0
env -i PATH="$PATH" TMPDIR="$H" HOME="$H" CFFIXED_USER_HOME="$H" ROBIN_JOINT_HOME="$H" \
  ROBIN_SOCKET="$H/Library/Application Support/Robin/robind.sock" \
  ROBIN_CODEX="$H/codex" ROBIN_CLAUDE="$H/claude" ROBIN_SECURITY="$H/security" ROBIN_LOOK_SPARES=0 \
  ROBIN_BOARD_NO_OPEN=1 ROBIN_BOARD_DIR="$H/assets" ROBIN_BOARDS_DIR="$H/boards" \
  "$APP/joint" "$@" 2> "$H/log" || status=$?
[ -z "${KEEP_LOG:-}" ] || cp "$H/log" "$KEEP_LOG"
exit $status
