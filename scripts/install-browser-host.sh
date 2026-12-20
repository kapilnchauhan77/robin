#!/usr/bin/env bash
# Writes the Chrome native messaging host manifest for Robin's browser extension.
# Usage: scripts/install-browser-host.sh <extension-id> [path-to-robin-native-host]
# The extension id is shown on chrome://extensions after "Load unpacked" (32 letters, a to p).
# ROBIN_NMH_DIR overrides the target folder (default: Chrome's NativeMessagingHosts folder for your user).
set -euo pipefail
cd "$(dirname "$0")/.."

ID="${1:-}"
if ! [[ "$ID" =~ ^[a-p]{32}$ ]]; then
  echo "usage: $0 <extension-id> [path-to-robin-native-host]" >&2
  echo "the extension id is 32 letters a to p (chrome://extensions, Developer mode)" >&2
  exit 2
fi

HOST="${2:-}"
if [ -z "$HOST" ]; then
  for c in "build/Robin.app/Contents/MacOS/robin-native-host" "/Applications/Robin.app/Contents/MacOS/robin-native-host" "target/release/robin-native-host"; do
    [ -x "$c" ] && HOST="$c" && break
  done
fi
if [ -z "$HOST" ] || [ ! -x "$HOST" ]; then
  echo "robin-native-host not found. Build it first (scripts/build.sh) or pass its path." >&2
  exit 1
fi
HOST="$(cd "$(dirname "$HOST")" && pwd)/$(basename "$HOST")"
# The values go into JSON (a double quote would break it) and through sed (escape \, & and the | delimiter).
case "$HOST$ID" in *\"*|*\\*) echo "unsupported character in path" >&2; exit 1 ;; esac
esc() { printf '%s' "$1" | sed -e 's/[\\&|]/\\&/g'; }

DIR="${ROBIN_NMH_DIR:-$HOME/Library/Application Support/Google/Chrome/NativeMessagingHosts}"
mkdir -p "$DIR"
sed -e "s|__HOST_PATH__|$(esc "$HOST")|" -e "s|__EXTENSION_ID__|$(esc "$ID")|" extensions/chrome/com.robin.native.json > "$DIR/com.robin.native.json"
chmod 644 "$DIR/com.robin.native.json"
echo "wrote $DIR/com.robin.native.json"
echo "host: $HOST"
echo "Restart Chrome (or reload the extension) so it finds the host."
