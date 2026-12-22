import AppKit
import Carbon.HIToolbox

// Unit tests for the parts of the app that only compute (scripts/test-swift.sh). Nothing here posts an event, reads
// another app or opens the microphone.

@main
@MainActor
struct Tests {
    static var failed = 0

    static func check(_ ok: Bool, _ what: String, line: Int = #line) {
        if !ok { failed += 1; print("FAILED line \(line): \(what)") }
    }

    static func main() {
        shortcutsFollowTheLayout()
        approvalKeys()
        lineBreaks()
        speechEnd()
        skillArguments()
        print(failed == 0 ? "ok" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }

    static func layout(_ id: String) -> KeyLayout? {
        let q = [kTISPropertyInputSourceID as String: id] as CFDictionary
        guard let l = TISCreateInputSourceList(q, true)?.takeRetainedValue() as? [TISInputSource], let src = l.first else { return nil }
        return KeyLayout(KeyLayout.data(src))
    }

    static func shortcutsFollowTheLayout() {
        guard let us = layout("com.apple.keylayout.US"), let fr = layout("com.apple.keylayout.French") else {
            return check(false, "the US and French layouts come with macOS")
        }
        let a = KeyParser.parse("Cmd+A", us)
        check(a?.code == 0 && a?.flags == .maskCommand, "US cmd+a")
        // On a French keyboard the US position of A is Q, and Cmd-Q quits.
        check(KeyParser.parse("cmd+a", fr)?.code == 12, "French cmd+a")
        check(KeyParser.parse("cmd+w", fr)?.code == 6, "French cmd+w")
        let one = KeyParser.parse("1", fr)
        check(one?.code == 18 && one?.flags == .maskShift, "French 1 needs Shift")
        check(KeyParser.parse("cmd+1", fr)?.flags == .maskCommand, "a shortcut keeps its modifiers")
        // Without layout data the US positions stand in. Names do not depend on the layout.
        check(KeyParser.parse("cmd+a", KeyLayout(nil))?.code == 0, "fallback")
        check(KeyParser.parse("shift+return", fr)?.code == 36, "return")
        for bad in ["cmd+", "hyper+a", "notakey", ""] { check(KeyParser.parse(bad, us) == nil, "\(bad) is no key") }
    }

    static func approvalKeys() {
        func press(_ keys: [(UInt16, Bool, Bool, Double)]) -> ChoiceKeys.Use {
            var k = ChoiceKeys(), last = ChoiceKeys.Use.none
            for (code, plain, repeated, age) in keys { last = k.press(code, plain: plain, repeated: repeated, age: age) }
            return last
        }
        check(press([(36, true, false, 2)]) == .yes, "Return approves")
        check(press([(36, true, false, 0.6)]) == .none, "a Return already on its way does not")
        check(press([(4, true, false, 1.5), (36, true, false, 3)]) == .none, "nor the Return after a typed word")
        check(press([(4, true, true, 0.1), (36, true, false, 3)]) == .none, "nor after a held key")
        check(press([(9, false, false, 1.5), (36, true, false, 3)]) == .none, "nor after a paste")
        check(press([(36, false, false, 2)]) == .none, "Cmd-Return is the app's")
        check(press([(4, true, false, 1.5), (53, true, false, 3)]) == .no, "Esc still refuses")
    }

    static func lineBreaks() {
        check(Hands.lineBreak(role: "AXTextArea", app: "com.tinyspeck.slackmacgap") == .maskShift, "a chat gets a line, not a send")
        check(Hands.lineBreak(role: nil, app: nil) == .maskShift, "unknown focus")
        check(Hands.lineBreak(role: "AXTextArea", app: "com.apple.Notes") == [], "a new line in Notes")
        check(Hands.lineBreak(role: "AXSearchField", app: "com.apple.Safari") == [], "a search")
    }

    static func speechEnd() {
        let t = EnergyTracker(), rate = 16_000.0
        var now = 0.0
        func feed(_ ms: Double, _ level: Float) {
            now += ms
            let s = [Float](repeating: level, count: Int(rate * ms / 1000))
            s.withUnsafeBufferPointer { t.feed($0.baseAddress!, count: s.count, rate: rate, arrivalMs: now) }
        }
        feed(200, 0)
        check(t.speechEndMs == nil, "no speech yet")
        feed(300, 0.2)
        check(t.speechEndMs == nil, "still speaking")
        feed(80, 0)
        check(t.speechEndMs == nil, "80 ms is not a pause")
        feed(40, 0)
        check(t.speechEndMs.map { abs($0 - 500) < 1 } ?? false, "ended when the sound did, not when it was noticed")
        feed(20, 0.2)
        check(t.speechEndMs == nil, "speaking again")
    }

    static func skillArguments() {
        check(SkillArgs.emails(["dana@example.com"]) == ["dana@example.com"], "an address")
        check(SkillArgs.emails(["Dana <dana@example.com>"]) == nil && SkillArgs.emails(["a@example.com,b@example.com"]) == nil, "one plain address each")
        check(SkillArgs.string("a\nb", max: 10) == nil && SkillArgs.string("a\nb", max: 10, multiline: true) == "a\nb", "line breaks")
        check(SkillArgs.int(true, 0...5, default: 1) == nil && SkillArgs.int(nil, 0...5, default: 1) == 1 && SkillArgs.int(9, 0...5, default: 1) == nil, "numbers")
        check(SkillArgs.httpsURL("http://example.com") == nil && SkillArgs.httpsURL("https://example.com/a") != nil, "https only")
    }
}
