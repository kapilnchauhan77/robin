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
        runAsHelper()
        // A picture of the settings window from a fixture, drawn offscreen like `--settings-shot` (verify/provider-ui/).
        if let f = ProcessInfo.processInfo.environment["ROBIN_SHOT_FIXTURE"], let png = ProcessInfo.processInfo.environment["ROBIN_SHOT_OUT"] {
            let tab = ProcessInfo.processInfo.environment["ROBIN_SHOT_TAB"] ?? "general"
            SettingsFixture.parse(["--settings", tab, "--settings-fixture", f, "--settings-shot", png, "--settings-size", ProcessInfo.processInfo.environment["ROBIN_SHOT_SIZE"] ?? "620x720", "--settings-scale", "2", "--appearance", ProcessInfo.processInfo.environment["ROBIN_SHOT_APPEARANCE"] ?? "light"])?.run()
        }
        // ROBIN_ONLY=status runs the tests of the Status tab's setup alone (verify/status-ui.sh).
        if ProcessInfo.processInfo.environment["ROBIN_ONLY"] == "status" {
            statusSetupTests()
            print(failed == 0 ? "ok" : "\(failed) failed")
            exit(failed == 0 ? 0 : 1)
        }
        if let group = ProcessInfo.processInfo.environment["ROBIN_ONLY"] {
            switch group {
            case "providers": providerTests()
            case "bar": barTests()
            case "dot": dotTests()
            case "settle": settleTests()
            default: print("Unknown test group."); exit(2)
            }
            print(failed == 0 ? "ok" : "\(failed) failed")
            exit(failed == 0 ? 0 : 1)
        }
        // ROBIN_ONLY=tasks runs the tests of the Tasks tab alone.
        if ProcessInfo.processInfo.environment["ROBIN_ONLY"] == "tasks" {
            tasksTests()
            print(failed == 0 ? "ok" : "\(failed) failed")
            exit(failed == 0 ? 0 : 1)
        }
        shortcutsFollowTheLayout()
        approvalKeys()
        whoHasTheKeyboard()
        approvalClicks()
        askedForCards()
        markAfterDrop()
        escInRobinsField()
        lineBreaks()
        speechEnd()
        skillArguments()
        aHeadsetThatSwitchesIsReopenedAtOnce()
        settingsFileTests()
        settingsTests()
        tasksTests()
        providerTests()
        statusSetupTests()
        contractTests()
        dotTests()
        handsTests()
        readingTests()
        settleTests()
        openerTests()
        inkTests()
        pauseTests()
        barLogicTests()
        barTests()
        growingAnswer()
        jobOfAnAnswer()
        growingCardStaysInPlace()
        aTasksOwnEscLeavesTheAnswer()
        print(failed == 0 ? "ok" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }

    /// Every start switched the headset, and waiting 1.5 s switched it back, for 22 s.
    static func aHeadsetThatSwitchesIsReopenedAtOnce() {
        var m = MicSwitch()
        check(m.changed(early: true).min() ?? 9 <= 0.3, "the first change after a start is looked at quickly")
        check(m.changed(early: true).contains { $0 >= 1.5 }, "a stop that comes late is still seen")
        for _ in 0..<50 { _ = m.changed(early: true) }
        check(m.changed(early: true).min() ?? 0 >= 1.5, "a device that never settles is not reopened four times a second")
        check(m.changed(early: false).isEmpty, "a change of a steady microphone is rebuilt by the caller")
        check(m.changed(early: true).min() ?? 9 <= 0.3, "and the next switch is quick again")
        var u = MicSwitch()
        check(u.unsettled() <= 0.3, "a format that is not settled yet is looked at quickly")
        for _ in 0..<50 { _ = u.unsettled() }
        check(u.unsettled() >= 2, "one that never settles is not tried four times a second")
        u.started()
        check(u.unsettled() <= 0.3, "and after a start it is quick again")
        func settled(_ d: (Double, Int), _ e: (Double, Int), any: Bool = false) -> Bool {
            MicSwitch.settled(device: (rate: d.0, channels: d.1), engine: (rate: e.0, channels: e.1), anyChannels: any)
        }
        check(!settled((0, 0), (0, 0)) && !settled((0, 1), (48000, 1)), "a device without a rate is still switching")
        check(!settled((24000, 1), (48000, 1)) && !settled((48000, 2), (48000, 1)), "a stale format is not settled")
        check(settled((48000, 1), (48000, 1)) && settled((48000, 1), (48000, 3), any: true), "the same format is, and voice processing may add channels")
    }

    static func growingAnswer() {
        var a = GrowingAnswer()
        check(a.more("l1") && a.more("l1") && a.end("l1", "It is.") == "It is.", "the text grows and its card ends it")
        check(!a.more("l1"), "text after its card is dropped")
        check(a.more("l2"), "the next question starts fresh")
        check(a.closeByUser(ink: nil) == ["l2"], "Esc closes the text that grows")
        check(!a.more("l2") && a.end("l2", "It is.") == nil, "text the user closed does not come back, nor its card")
        check(a.end(nil, "Done.") == "Done." && a.closeByUser(ink: nil).isEmpty, "Esc on another card closes no answer")
        check(a.more("l3"), "the next question still shows")
        a.close()
        check(!a.more("l3") && a.end("l3", "It is.") != nil, "a cleared text does not grow on, and its card shows")
        check(a.closeByUser(ink: nil) == ["l3"] && a.end("l3", "It is.") == nil, "Esc closes the whole answer too")
        check(a.more("l4") && a.end(nil, "Done.") != nil && !a.more("l4"), "another card is not overwritten by more text")
        check(a.closeByUser(ink: nil).isEmpty && a.end("l4", "It is.") != nil, "and Esc on it leaves the answer that is still coming")
        check(a.end(nil, "Which project?") != nil && a.closeByUser(ink: nil) == ["l4"], "Esc on a card that covers the answer closes the answer")
        check(a.closeByUser(ink: "l6") == ["l6"] && !a.more("l6") && a.end("l6", "It is.") == nil, "Esc on an answer's marks closes the text to come")
    }

    static func jobOfAnAnswer() {
        let answer = "It is.\n\nIt has parts.", both = answer + "\n\nI started a job."
        var a = GrowingAnswer()
        check(a.end("l1", answer) != nil && a.end("l1", both) == both, "a job's card shows the answer again")
        check(a.closeByUser(ink: nil) == ["l1"], "and Esc on it closes the answer")
        check(a.end("l2", answer) != nil && a.closeByUser(ink: nil) == ["l2"] && a.end("l2", both) == "I started a job.", "a closed answer does not come back with its job")
        check(a.closeByUser(ink: nil).isEmpty, "the news of the job is not the answer")
        check(a.more("l3") && a.closeByUser(ink: nil) == ["l3"] && a.end("l3", answer) == nil, "closed while it grew, no paragraph of it shows")
        check(a.end("l3", both) == "I started a job.", "nor does it come back with its job")
        check(a.end("l4", answer) != nil && a.end("l3", both) != nil && a.closeByUser(ink: nil) == ["l4"], "Esc then closes the newer answer under it")
    }

    /// Registers no hot key.
    final class TestEsc: EscKey {
        var taken = false
        override func enable() { taken = true }
        override func disable() { taken = false }
    }

    static func aTasksOwnEscLeavesTheAnswer() {
        let esc = TestEsc()
        let overlay = AnswerOverlay(card: Card(panel: HiddenPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true)), esc: esc)
        var closed: [String] = [], presses = 0
        overlay.onAnswerClosed = { closed.append($0) }
        overlay.onEsc = { presses += 1 }
        overlay.growCard(id: "l1", "A shopping")
        check(esc.taken, "Esc closes a growing answer")
        overlay.letEscThrough()
        check(!esc.taken, "the task's own Esc goes to the app")
        overlay.growCard(id: "l1", "A shopping list")
        esc.onPress?()
        check(!esc.taken && closed.isEmpty && presses == 0, "more text does not take it back, and nothing is closed")
        let end = Date().addingTimeInterval(5)
        while !esc.taken && Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
        check(esc.taken, "then the user's Esc counts again")
        esc.onPress?()
        check(closed == ["l1"] && presses == 1 && !esc.taken, "and closes the answer")
    }

    /// A panel that is laid out but never comes on the screen.
    final class HiddenPanel: NSPanel {
        override func orderFrontRegardless() {}
    }

    static func growingCardStaysInPlace() {
        let card = Card(panel: HiddenPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true))
        let long = String(repeating: "Words that fill the card. ", count: 60)
        func top() -> [CGFloat] { [card.panel.frame.minX, card.panel.frame.maxY, card.panel.frame.width] }
        card.show("Short.", ttlMs: 8000, error: false)
        let short = card.panel.frame
        // Marks: none, one that only a long text reaches, and one that also takes the bottom of the screen.
        let below = NSRect(x: short.midX, y: short.minY - 40, width: 10, height: 10)
        let s = NSScreen.main?.visibleFrame ?? .zero
        for avoid in [[], [below], [below, NSRect(x: s.midX, y: s.minY + 100, width: 10, height: 10)]] {
            card.hide()
            card.avoid = avoid
            card.grow("It is")
            let at = top()
            for t in ["It is the Save button.", String(long.prefix(250)), long] {
                card.grow(t)
                check(top() == at, "the text does not move as it grows")
                check(!avoid.contains { $0.intersects(card.panel.frame) }, "the marks stay clear")
            }
            card.grow("It is the Save button.")
            card.show("It is the Save button.", ttlMs: 8000, error: false, ends: true)
            check(top() == at, "nor when the whole answer ends it")
        }
        card.avoid = []
        card.show("Short.", ttlMs: 8000, error: false)
        check(card.panel.frame == short, "another card has its own size and place")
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
        func press(_ keys: [(UInt16, Bool, Bool, Double)], ours: Bool = true) -> ChoiceKeys.Use {
            var k = ChoiceKeys(), last = ChoiceKeys.Use.none
            for (code, plain, repeated, age) in keys { last = k.press(code, ours: ours, plain: plain, repeated: repeated, age: age) }
            return last
        }
        check(press([(36, true, false, 2)]) == .yes, "Return on the card approves")
        check(press([(36, true, false, 2)], ours: false) == .none, "Return in another app does not")
        check(press([(53, true, false, 2)], ours: false) == .no, "Esc refuses from any app")
        check(press([(36, true, false, 0.6)]) == .none, "a Return already on its way does not")
        check(press([(4, true, false, 1.5), (36, true, false, 3)]) == .none, "nor the Return after a typed word")
        check(press([(4, true, true, 0.1), (36, true, false, 3)]) == .none, "nor after a held key")
        check(press([(9, false, false, 1.5), (36, true, false, 3)]) == .none, "nor after a paste")
        check(press([(36, false, false, 2)]) == .none, "Cmd-Return is the app's")
        check(press([(4, true, false, 1.5), (53, true, false, 3)]) == .no, "Esc still refuses")
    }

    @MainActor
    static func whoHasTheKeyboard() {
        let r = NSRect(x: 0, y: 0, width: 200, height: 40)
        let card = makePanel(r, level: .statusBar, keyboard: true)
        check(card.canBecomeKey && ChoiceKeys.hasKeyboard(card), "the card, once clicked")
        check(!ChoiceKeys.hasKeyboard(nil), "another app")
        check(!ChoiceKeys.hasKeyboard(makePanel(r, level: .statusBar)), "the mark or the ink")
        let settings = NSWindow(contentRect: r, styleMask: [.titled], backing: .buffered, defer: true)
        check(!ChoiceKeys.hasKeyboard(settings), "the settings window")
        let field = NSTextView(frame: r)
        card.contentView = field
        card.makeFirstResponder(field)
        check(ChoiceKeys.hasKeyboard(card), "an empty field")
        field.string = "open Notes"
        check(!ChoiceKeys.hasKeyboard(card), "Return sends the text in the field, it never presses Send")
    }

    static func lineBreaks() {
        check(Hands.lineBreak(role: "AXTextArea", app: "com.tinyspeck.slackmacgap") == .maskShift, "a chat gets a line, not a send")
        check(Hands.lineBreak(role: nil, app: nil) == .maskShift, "unknown focus")
        check(Hands.lineBreak(role: "AXTextArea", app: "com.apple.Notes") == [], "a new line in Notes")
        check(Hands.lineBreak(role: "AXSearchField", app: "com.apple.Safari") == [], "a search")
    }

    static func approvalClicks() {
        check(!ChoiceKeys.clickCounts(age: 0.3), "a click meant for the card before this one approves nothing")
        check(ChoiceKeys.clickCounts(age: 0.8), "a click on the card the user sees")
    }

    static func askedForCards() {
        check(ChoiceCard.askedFor("l4.q2", keys: false, input: true), "a lesson's question")
        for id in ["l4.h2", "cf12", "tf3", "ex.c1", "jb.c2", "jb.o3", "mc4"] { check(ChoiceCard.askedFor(id, keys: false, input: false), "\(id) was asked for") }
        for id in ["p1", "n1", "amb1", "mon1", "gd1", "ag1"] { check(!ChoiceCard.askedFor(id, keys: false, input: false), "\(id) came unasked") }
    }

    static func markAfterDrop() {
        func after(_ s: String, _ l: String = "", wake: Bool = false, paused: Bool = false) -> [String?] {
            let (s, l) = PresenceMark.afterDrop(state: s, label: l, wake: wake, drawing: "Drawing", paused: paused)
            return [s, l]
        }
        check(after("drawing", "\u{201C}words heard\u{201D}") == ["drawing", "Drawing"], "drawing goes on")
        check(after("heard", "Paused") == ["heard", "Paused"], "a paused task still says so")
        check(after("listening", wake: true) == ["listening", "Listening\u{2026}"], "the follow-up window stays open")
        check(after("listening", paused: true) == ["idle", nil], "never listening while paused")
        check(after("drop", "Drop here") == ["idle", nil], "nothing was on")
    }

    static func escInRobinsField() {
        func key(_ code: UInt16, repeated: Bool = false, robins: Bool = false) -> NSEvent {
            let c = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true)!
            if repeated { c.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }
            if robins { c.setIntegerValueField(.eventSourceUserData, value: robinEventMarker) }
            return NSEvent(cgEvent: c)!
        }
        check(UserInputMonitor.isUsersEsc(key(53)), "Esc in the answer field")
        check(!UserInputMonitor.isUsersEsc(key(53, repeated: true)) && !UserInputMonitor.isUsersEsc(key(53, robins: true)), "a held Esc and Robin's own")
        check(!UserInputMonitor.isUsersEsc(key(0)), "no other key typed there")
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
