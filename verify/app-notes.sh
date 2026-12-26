#!/usr/bin/env bash
# The text rules of ~/Robin/apps.md alone: native/macos/Robin/Sources/AppNotes.swift compiled with the tests of
# TasksTests.swift between "apps.md as text" and "the model on temporary files". They use no file, no window and no
# network, so this compiles in seconds. The ledger row tasks-app-notes-text runs it.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
python3 -I - "$OUT" <<'PY'
import sys
s = open("native/macos/Robin/Tests/TasksTests.swift").read()
a = s.index("    // MARK: apps.md as text")
b = s.index("    // MARK: the model on temporary files")
open(sys.argv[1] + "/main.swift", "w").write('''import Foundation
@main @MainActor struct Tests {
    static var failed = 0
    static func check(_ ok: Bool, _ what: String, line: Int = #line) { if !ok { failed += 1; print("FAILED line \\(line): \\(what)") } }
    static func main() {
        appNotesAreRead()
        appNotesAreEdited()
        appNotesKeepTheLimits()
        print(failed == 0 ? "ok" : "\\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }
''' + s[a:b] + "}\n")
PY
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/run" native/macos/Robin/Sources/AppNotes.swift "$OUT/main.swift"
"$OUT/run"
