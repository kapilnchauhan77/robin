#!/usr/bin/env bash
# Builds build/Robin.app (Swift app + robind if present).
set -euo pipefail
cd "$(dirname "$0")/.."
# Built next to the working app, which is replaced only at the end: a failed step leaves it as it was.
APP=build/new/Robin.app
MACOS=$APP/Contents/MacOS

if [ -f Cargo.toml ] && [ -d crates/robind ]; then
  cargo build --release -p robind
else
  echo "warning: crates/robind not found, building the app without the daemon" >&2
fi

rm -rf build/new
mkdir -p "$MACOS"
# Swift 6 language mode: builds clean (only an installTap deprecation warning).
swiftc -O -parse-as-library -swift-version 6 -o "$MACOS/Robin" native/macos/Robin/Sources/*.swift
cp native/macos/Robin/Info.plist "$APP/Contents/Info.plist"
mkdir -p "$APP/Contents/Resources"
cp native/macos/Robin/Icon/AppIcon.icns native/macos/Robin/Icon/MenuIcon.pdf "$APP/Contents/Resources/"
# Which source this build is from: the app logs both and sends them to robind.
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $(git rev-list --count HEAD 2>/dev/null || echo 1)" \
  -c "Add :RobinRevision string $(git describe --always --dirty 2>/dev/null || echo unknown)" "$APP/Contents/Info.plist"
[ -f target/release/robind ] && cp target/release/robind "$MACOS/robind"
# Coding agents: the hook Claude Code and Codex call (installed by `robin-hook install`, never automatically).
[ -f target/release/robin-hook ] && cp target/release/robin-hook "$MACOS/robin-hook"
# The words of the voice languages: the one table robind compiles in, so both sides read the same words.
cp crates/robind/src/tongues.json "$APP/Contents/Resources/tongues.json"
# P3: Chrome native messaging host (installed for the user by scripts/install-browser-host.sh, never automatically).
[ -f target/release/robin-native-host ] && cp target/release/robin-native-host "$MACOS/robin-native-host"
# History graph refresh (docs/HISTORY.md): robind runs it on "refresh my history"; the nightly launchd agent is installed
# by `robin-history install`, never automatically.
[ -f target/release/robin-history ] && cp target/release/robin-history "$MACOS/robin-history"

# P0 board page (Excalidraw + ELK), served by robind from Contents/Resources/board.
if [ -f board/package.json ]; then
  # Also when package-lock.json changed since the last install.
  if [ ! -d board/node_modules ] || [ board/package-lock.json -nt board/node_modules/.package-lock.json ]; then
    npm --prefix board ci --no-audit --no-fund
  fi
  npm --prefix board run build
  cp -R board/dist "$APP/Contents/Resources/board"
fi

# A stable identity keeps macOS permissions (microphone) across rebuilds. Ad-hoc signing resets them.
if [ -z "${ROBIN_SIGN_ID:-}" ] && security find-identity -p codesigning 2>/dev/null | grep -q '"Robin Local"'; then
  ROBIN_SIGN_ID="Robin Local"
fi
codesign --force --deep --sign "${ROBIN_SIGN_ID:--}" "$APP"
codesign --verify --deep --strict "$APP"
rm -rf build/Robin.app
mv "$APP" build/Robin.app
rmdir build/new
echo "built build/Robin.app"
