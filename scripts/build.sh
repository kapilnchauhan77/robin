#!/usr/bin/env bash
# Builds build/Robin.app (Swift app + robind if present).
set -euo pipefail
cd "$(dirname "$0")/.."
# Build next to the working app so the finished bundle can replace it in one rename.
mkdir -p build
stage=$(mktemp -d build/robin.XXXXXX)
trap 'rm -rf "$stage"' EXIT
APP=$stage/Robin.app
MACOS=$APP/Contents/MacOS
mkdir -p "$MACOS" "$APP/Contents/Resources"
export MACOSX_DEPLOYMENT_TARGET=14.0
export RUSTUP_AUTO_INSTALL=0

executables=(Robin)
if [ -f Cargo.toml ] && [ -d crates/robind ]; then
  executables+=(robind robin-hook robin-history robin-native-host)
  cp crates/robind/src/tongues.json "$APP/Contents/Resources/tongues.json"
else
  echo "warning: crates/robind not found, building the app without the daemon" >&2
fi

build_slice() {
  local arch=$1 out=$2 executable
  shift 2
  mkdir -p "$out"
  if [ "${#executables[@]}" -gt 1 ]; then
    # Cargo reports the actual executable paths, including configured target directories.
    cargo build --release -p robind --message-format=json-render-diagnostics "$@" |
      python3 -c '
import json
from pathlib import Path
import shutil
import sys

out, *required = sys.argv[1:]
artifacts = {}
for line in sys.stdin:
    message = json.loads(line)
    if message["reason"] != "compiler-artifact" or not message["executable"]:
        continue
    target = message["target"]
    if "bin" in target["kind"] and target["name"] in required:
        artifacts[target["name"]] = message["executable"]
for name in required:
    if name not in artifacts or not Path(artifacts[name]).is_file():
        sys.exit(f"error: Cargo did not produce {name}")
    shutil.copy2(artifacts[name], Path(out) / name)
' "$out" "${executables[@]:1}"
  fi

  "${SWIFTC:-swiftc}" -O -parse-as-library -swift-version 6 \
    -target "$arch-apple-macosx$MACOSX_DEPLOYMENT_TARGET" \
    -D ROBIN_PACKAGED_VOICE_BENCH -o "$out/Robin" native/macos/Robin/Sources/*.swift \
    evals/voice/bench.swift evals/voice/transcribe-bench.swift
  for executable in "${executables[@]}"; do
    if [ "$(lipo -archs "$out/$executable")" != "$arch" ]; then
      echo "error: expected a $arch slice for $executable" >&2
      return 1
    fi
  done
}

if [ "${ROBIN_UNIVERSAL:-}" = 1 ]; then
  build_slice arm64 "$stage/arm64" --offline --target aarch64-apple-darwin
  build_slice x86_64 "$stage/x86_64" --offline --target x86_64-apple-darwin
  for executable in "${executables[@]}"; do
    lipo -create "$stage/arm64/$executable" "$stage/x86_64/$executable" -output "$MACOS/$executable"
  done
else
  build_slice "$(uname -m)" "$MACOS"
fi

cp native/macos/Robin/Info.plist "$APP/Contents/Info.plist"
cp native/macos/Robin/Icon/AppIcon.icns native/macos/Robin/Icon/MenuIcon.pdf "$APP/Contents/Resources/"
# Which source this build is from: the app logs both and sends them to robind.
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $(git rev-list --count HEAD 2>/dev/null || echo 1)" \
  -c "Add :RobinRevision string $(git describe --always --dirty 2>/dev/null || echo unknown)" "$APP/Contents/Info.plist"

# P0 board page (Excalidraw + ELK), served by robind from Contents/Resources/board.
if [ -f board/package.json ]; then
  # Also when package-lock.json changed since the last install.
  if [ ! -d board/node_modules ] || [ board/package-lock.json -nt board/node_modules/.package-lock.json ]; then
    if [ "${ROBIN_UNIVERSAL:-}" = 1 ]; then
      npm --prefix board ci --no-audit --no-fund --offline
    else
      npm --prefix board ci --no-audit --no-fund
    fi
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
python3 - "$APP" build/Robin.app <<'PYTHON'
import ctypes
import os
import sys

stage, destination = sys.argv[1:]
if os.path.lexists(destination):
    # Darwin RENAME_SWAP atomically exchanges both paths on the same filesystem.
    rename_swap = 0x00000002
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(stage), os.fsencode(destination), rename_swap) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
else:
    os.rename(stage, destination)
PYTHON
echo "built build/Robin.app"
