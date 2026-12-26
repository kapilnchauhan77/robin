#!/usr/bin/env bash
# Pictures of the Tasks tab next to its sibling tabs, drawn offscreen from fake state by the test program (the same drawing
# as `--settings-shot`). Nothing is real: no robind, no Keychain, no apps.md or home of the user. Usage:
# shots.sh <test program kept with ROBIN_KEEP_BIN> <output folder>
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
base["choices"] += [
    {"value": "claude/haiku", "name": "Haiku", "note": "", "group": "Claude", "ready": True, "why": None, "roles": ["hands", "answers"]},
    {"value": "claude/sonnet", "name": "Sonnet", "note": "", "group": "Claude", "ready": True, "why": None, "roles": ["hands", "answers", "drawing"]},
    {"value": "ollama/llama", "name": "llama", "note": "", "group": "Ollama", "ready": True, "why": None, "roles": ["hands", "answers", "drawing"]},
]
apps = "## com.apple.mail\n- Use the Send button, not Return.\n- Ignore drafts.\n\n## com.tinyspeck.slackmacgap\n\n## com.apple.notes\n- Keep each line short.\n"
def write(name, **app):
    d = json.loads(json.dumps(base))
    d["app"] = dict({"apps": ["Mail=com.apple.mail", "Slack=com.tinyspeck.slackmacgap", "Notes=com.apple.notes", "Safari=com.apple.Safari"], "apps_md": apps}, **app)
    json.dump(d, open(f"{tmp}/{name}.json", "w"))
write("tasks")
write("general")
write("tasks-editing", app_draft={"id": "com.apple.mail", "text": "Use the Send button, not Return.\nIgnore drafts."})
write("tasks-too-long", app_draft={"id": "com.apple.notes", "text": "x" * 230})
d = json.loads(json.dumps(base))
d["models"]["answers"]["source"] = "env"
d["settings"]["screenshots"] = {"value": "never", "source": "file", "problem": None}
d["settings"]["max_steps"] = {"value": 100, "source": "env", "problem": None}
d["app"] = {"apps": ["Mail=com.apple.mail"], "apps_md": "## Notes only\n- not an app\n"}
json.dump(d, open(f"{tmp}/tasks-locked.json", "w"))
d = json.loads(json.dumps(base)); d["models"] = None; d["choices"] = None; d["app"] = {"offline": True}
json.dump(d, open(f"{tmp}/tasks-older.json", "w"))
PY
mkdir "$TMP/home"
shot() {
  for appearance in light dark; do
    HOME="$TMP/home" CFFIXED_USER_HOME="$TMP/home" ROBIN_SOCKET="$TMP/none.sock" ROBIN_SETTINGS="$TMP/home/settings.json" \
      ROBIN_SHOT_FIXTURE="$TMP/$1.json" ROBIN_SHOT_OUT="$OUT/$1-$appearance.png" ROBIN_SHOT_TAB="$2" ROBIN_SHOT_APPEARANCE="$appearance" "$BIN"
    test -s "$OUT/$1-$appearance.png"
  done
}
shot tasks tasks
shot tasks-editing tasks
shot tasks-too-long tasks
shot tasks-locked tasks
shot tasks-older tasks
shot general general
ls "$OUT"
