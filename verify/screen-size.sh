#!/usr/bin/env bash
# The pixels of a task's picture alone: every source but App.swift compiled with the block "picture size" of
# native/macos/Robin/Tests/ReadingTests.swift. It builds in-memory images, encodes them with the real JPEG encoder and reads
# them back, so it needs no screen, window, app or network. The ledger row screen-size runs it.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
python3 -I - "$OUT" <<'PY'
import sys
s = open("native/macos/Robin/Tests/ReadingTests.swift").read()
a = s.index("    // MARK: picture size")
b = s.index("    // MARK: end picture size")
open(sys.argv[1] + "/main.swift", "w").write('''import AppKit
@main @MainActor struct Tests {
    static var failed = 0
    static func check(_ ok: Bool, _ what: String, line: Int = #line) { if !ok { failed += 1; print("FAILED line \\(line): \\(what)") } }
    static func main() {
        aCropIsSmallerThanThePictureOfTheDisplay()
        print(failed == 0 ? "ok" : "\\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }
''' + s[a:b] + "}\n")
PY
SRC=()
for f in native/macos/Robin/Sources/*.swift; do [ "$(basename "$f")" = App.swift ] || SRC+=("$f"); done
swiftc -Onone -parse-as-library -swift-version 6 -suppress-warnings -o "$OUT/run" "${SRC[@]}" "$OUT/main.swift"
HOME="$OUT" CFFIXED_USER_HOME="$OUT" ROBIN_SOCKET="$OUT/none.sock" ROBIN_SETTINGS="$OUT/settings.json" "$OUT/run"
