#!/usr/bin/env bash
# Pictures of the Status tab as it is now (the AI rows with their program paths, the providers after them, and Your dot),
# drawn offscreen from fake state by the test program (the same drawing as `--settings-shot`). Nothing is real: no robind,
# no Mail, no ChatGPT, no Keychain, no files of the user. Usage: shots.sh <test program kept with ROBIN_KEEP_BIN> <output folder>
set -euo pipefail
BIN=$1
OUT=$2
cd "$(dirname "$0")/../.."
mkdir -p "$OUT"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
python3 -I - "$TMP" <<'PY'
import json, sys
tmp = sys.argv[1]
base = json.load(open("native/macos/Robin/Tests/settings_state.json"))
def row(i, state="not_approved", key=False, origin=None, approved=False, where=None):
    return {"id": i, "state": state, "has_key": key, "origin": origin, "approved": approved, "where": where, "tested": False}
rows = [row("anthropic", "no_key"), row("gemini", "ready", True, "https://generativelanguage.googleapis.com", True, "internet"),
        row("ollama", "ready", False, "http://localhost:11434", True, "this_mac"), row("custom")]
def write(name, settings=None, drop=()):
    d = json.loads(json.dumps(base))
    d["providers"] = rows
    for k, v in (settings or {}).items():
        d["settings"][k] = {"value": v[0], "source": v[1], "problem": v[2]}
    for k in drop:
        d["settings"].pop(k, None)
    json.dump(d, open(f"{tmp}/{name}.json", "w"))
write("unconfirmed")
write("confirmed", {"dot_confirmed": ("2026-12-24", "file", None), "claude_path": ("/usr/local/bin/claude", "file", None)})
write("email", {"dot_channel": ("email", "file", None), "dot_address": ("dot@example.com", "file", None),
                "dot_from": ("me@example.com", "file", None), "dot_confirmed": ("2026-12-22", "file", None)})
write("refused", {"codex_path": (None, "default", "value")})
write("off", {"dot_channel": ("off", "file", None)})
write("old", drop=("claude_path", "codex_path", "dot_channel", "dot_address", "dot_from", "dot_confirmed"))
PY
mkdir "$TMP/home"
for name in unconfirmed confirmed email refused off old; do
  for appearance in light dark; do
    HOME="$TMP/home" CFFIXED_USER_HOME="$TMP/home" ROBIN_SOCKET="$TMP/none.sock" ROBIN_SETTINGS="$TMP/home/settings.json" \
      ROBIN_SHOT_FIXTURE="$TMP/$name.json" ROBIN_SHOT_OUT="$OUT/status-$name-$appearance.png" ROBIN_SHOT_TAB=status ROBIN_SHOT_SIZE=620x1100 ROBIN_SHOT_APPEARANCE="$appearance" "$BIN"
    test -s "$OUT/status-$name-$appearance.png"
  done
done
ls "$OUT"
