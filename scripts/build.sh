#!/usr/bin/env bash
# Builds build/Robin.app (Swift app + robind if present).
set -euo pipefail
cd "$(dirname "$0")/.."
APP=build/Robin.app
MACOS=$APP/Contents/MacOS

if [ -f Cargo.toml ] && [ -d crates/robind ]; then
  cargo build --release -p robind
else
  echo "warning: crates/robind not found, building the app without the daemon" >&2
fi

rm -rf "$APP"
mkdir -p "$MACOS"
# Swift 6 language mode: builds clean (only an installTap deprecation warning).
swiftc -O -parse-as-library -swift-version 6 -o "$MACOS/Robin" native/macos/Robin/Sources/*.swift
cp native/macos/Robin/Info.plist "$APP/Contents/Info.plist"
[ -f target/release/robind ] && cp target/release/robind "$MACOS/robind"
# Coding agents: the hook Claude Code and Codex call (installed by `robin-hook install`, never automatically).
[ -f target/release/robin-hook ] && cp target/release/robin-hook "$MACOS/robin-hook"
# P3: Chrome native messaging host (installed for the user by scripts/install-browser-host.sh, never automatically).
[ -f target/release/robin-native-host ] && cp target/release/robin-native-host "$MACOS/robin-native-host"
# History graph refresh (docs/HISTORY.md): robind runs it on "refresh my history"; the nightly launchd agent is installed
# by `robin-history install`, never automatically.
[ -f target/release/robin-history ] && cp target/release/robin-history "$MACOS/robin-history"

# P0 board page (Excalidraw + ELK), served by robind from Contents/Resources/board.
if [ -f board/package.json ]; then
  [ -d board/node_modules ] || npm --prefix board ci --no-audit --no-fund
  npm --prefix board run build
  mkdir -p "$APP/Contents/Resources"
  cp -R board/dist "$APP/Contents/Resources/board"
fi

# A stable identity keeps macOS permissions (microphone) across rebuilds. Ad-hoc signing resets them.
if [ -z "${ROBIN_SIGN_ID:-}" ] && security find-identity -p codesigning 2>/dev/null | grep -q '"Robin Local"'; then
  ROBIN_SIGN_ID="Robin Local"
fi
codesign --force --deep --sign "${ROBIN_SIGN_ID:--}" "$APP"
codesign --verify --deep --strict "$APP"
echo "built $APP"
