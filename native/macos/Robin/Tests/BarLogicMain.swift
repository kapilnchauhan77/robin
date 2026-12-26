import Foundation

// The entry point of scripts/test-bar.sh: the logic of the command bar alone, with no window and no other part of the app.
// scripts/test-swift.sh runs the same tests inside Tests.swift.

@main
@MainActor
struct Tests {
    static var failed = 0

    static func check(_ ok: Bool, _ what: String, line: Int = #line) {
        if !ok { failed += 1; print("FAILED line \(line): \(what)") }
    }

    static func main() {
        barLogicTests()
        print(failed == 0 ? "ok" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }
}
