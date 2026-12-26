#!/usr/bin/env bash
# Pictures of the provider rows and sheet next to their siblings (the AI rows of Status and the question sheet), drawn
# offscreen from fake state by the test program (the same drawing as `--settings-shot`). Nothing is real: no robind, no
# Keychain, no files of the user. Usage: shots.sh <test program kept with ROBIN_KEEP_BIN> <output folder>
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
rows = [
    row("anthropic", "no_key"), row("minimax", "no_key"), row("deepseek", "no_key"), row("kimi", "no_key"), row("openrouter", "no_key"),
    row("openai", "no_key"),
    row("gemini", "ready", True, "https://generativelanguage.googleapis.com", True, "internet"),
    row("groq", "bad_key", True, "https://api.groq.com", True, "internet"),
    row("ollama", "ready", False, "http://localhost:11434", True, "this_mac"),
    row("lmstudio", "not_running", False, "http://localhost:1234", True, "this_mac"),
    row("custom"), row("custom-openai", "ready", False, "http://192.168.1.5:1234", True, "network"),
]
def write(name, **app):
    d = json.loads(json.dumps(base))
    d["providers"] = rows
    d["settings"]["providers"] = {"value": {"gemini": {"model": "gemini-3.8-flash", "images": "auto"},
                                            "custom-openai": {"base_url": "http://192.168.1.5:1234", "model": "llama-vl", "images": "auto"}},
                                  "source": "file", "problem": None}
    if app: d["app"] = app
    json.dump(d, open(f"{tmp}/{name}.json", "w"))
write("status")
write("general")
write("sheet-clear", asks_to_clear_names=True)
write("sheet-gemini", provider_sheet="gemini")
write("sheet-custom", provider_sheet="custom")
write("sheet-network", provider_sheet="custom-openai")
PY
mkdir "$TMP/home"
shot() {
  for appearance in light dark; do
    HOME="$TMP/home" CFFIXED_USER_HOME="$TMP/home" ROBIN_SOCKET="$TMP/none.sock" ROBIN_SETTINGS="$TMP/home/settings.json" \
      ROBIN_SHOT_FIXTURE="$TMP/$1.json" ROBIN_SHOT_OUT="$OUT/$1-$appearance.png" ROBIN_SHOT_TAB="$2" ROBIN_SHOT_APPEARANCE="$appearance" "$BIN"
    test -s "$OUT/$1-$appearance.png"
  done
}
shot status status
shot general general
shot sheet-clear general
shot sheet-gemini general
shot sheet-custom general
shot sheet-network general
ls "$OUT"
