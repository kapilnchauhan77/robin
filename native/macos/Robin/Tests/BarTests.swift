import AppKit

// The command bar with its real controller and fakes for the three things outside the app: the keys of macOS, the window
// server and robind. The panel is laid out but never comes on a screen, no key is taken from the Mac, and robind's side
// is a list of the messages sent to it.

@MainActor
private final class FakeKeys: GlobalKeys {
    var onPress: (BarKey) -> Void = { _ in }
    var onRelease: (BarKey) -> Void = { _ in }
    var on: [BarKey: Shortcut] = [:]
    /// Combinations that "another app" has.
    var taken: Set<String> = []
    var calls = 0
    func set(_ s: Shortcut?, for slot: BarKey) -> Bool {
        calls += 1
        if let s, taken.contains(s.text) { return false }
        on[slot] = s
        return true
    }
}

/// A panel that is never ordered onto the screen, and a keyboard that it has or has not.
private final class FakePanel: BarPanel {
    var fronted = 0, keyed = 0, outs = 0
    var key = false
    override func orderFrontRegardless() { fronted += 1 }
    override func orderOut(_ sender: Any?) {
        outs += 1
        guard key else { return }
        key = false
        delegate?.windowDidResignKey?(Notification(name: NSWindow.didResignKeyNotification))
    }
    override func makeKey() {
        keyed += 1
        key = true
        delegate?.windowDidBecomeKey?(Notification(name: NSWindow.didBecomeKeyNotification))
    }
    override var isKeyWindow: Bool { key }
}

@MainActor
private final class Rig {
    final class Sent { var all: [[String: Any]] = [] }
    let sent = Sent()
    let keys = FakeKeys()
    let panel: FakePanel
    let link: BarLink
    let bar: BarController
    var now = Date(timeIntervalSince1970: 1_000_000)
    var covers: [Bool] = [], tails: [String?] = [], running: [Bool] = [], frames = 0, settings = 0

    init() {
        panel = FakePanel(contentRect: NSRect(x: 0, y: 0, width: 520, height: 44), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        BarController.configure(panel)
        let sent = sent
        link = BarLink { sent.all.append($0) }
        var clock: () -> Date = { Date() }
        bar = BarController(link: link, keys: keys, panel: panel, now: { clock() })
        clock = { [weak self] in self?.now ?? .distantPast }
        bar.onCover = { [weak self] in self?.covers.append($0) }
        bar.onTail = { [weak self] in self?.tails.append($0) }
        bar.onRunning = { [weak self] in self?.running.append($0) }
        bar.onFrame = { [weak self] in self?.frames += 1 }
        bar.openSettings = { [weak self] in self?.settings += 1 }
    }

    var types: [String] { sent.all.compactMap { $0["type"] as? String } }
    func state(_ phase: String, label: String = "", step: Int = 3, ms: Double = 0, say: String? = nil, id: String = "h1") {
        var m: [String: Any] = ["type": "task_state", "id": id, "phase": phase, "label": label, "step": step, "max": 40, "actions": 4, "ms": ms, "first_ms": 1400.0]
        if let say { m["say"] = say }
        _ = link.receive(m)
    }
}

extension Tests {
    static func barTests() {
        // Words typed in the bar, in its history and in a task's label are the user's: none reaches the log (C7).
        let said = ["zebramarker", "quokkalabel", "wombatanswer"]
        logHasNone(of: said, but: ["bar typed chars"], barWindowTests)
        modelPickerRows()
        aCardSitsUnderTheBar()
    }

    private static func barWindowTests() {
        theShortcut()
        sendingWords()
        pastedWords()
        robindIsAway()
        theBarTakesNoKeyboard()
        theClockRunsOnlyWhereItIsSeen()
        theButtons()
        readableOverLightAndDarkWindows()
        clicksPassThrough()
        keysAreTakenOrRefused()
        returnEscAndUpInTheField()
    }

    // MARK: keys and focus

    private static func theShortcut() {
        let r = Rig()
        r.keys.onPress(.open)
        check(r.bar.mode == .open && r.panel.keyed == 1 && r.bar.hasKeyboard && r.covers == [true], "the shortcut opens the bar with the keyboard")
        check(r.types == ["bar"] && r.sent.all[0]["focus"] as? Bool == true, "and robind hears that the bar has it")
        r.keys.onPress(.open)
        check(r.bar.mode == .closed && !r.panel.key && !r.bar.hasKeyboard && r.covers == [true, false], "again: it closes and the keyboard goes back")
        check(r.sent.all.last?["focus"] as? Bool == false && r.types == ["bar", "bar"], "robind hears that too, once")
        r.bar.open(keyboard: false)
        check(r.panel.keyed == 1 && !r.bar.hasKeyboard, "the menu or a finished task can open it without the keyboard")
        r.keys.onPress(.open)
        check(r.bar.mode == .open && r.panel.keyed == 2 && r.bar.hasKeyboard, "an open bar without the keyboard is given it")
        r.keys.onPress(.talk)
        r.keys.onRelease(.talk)
        check(r.sent.all.suffix(2).map { $0["type"] as? String } == ["listen", "listen"] && r.sent.all.suffix(2).map { $0["on"] as? Bool } == [true, false], "the key to hold listens while it is held")
        let sent = r.sent.all.count
        r.keys.onRelease(.open)
        check(r.sent.all.count == sent, "letting go of the shortcut does nothing")
    }

    private static func sendingWords() {
        let r = Rig()
        r.bar.open(keyboard: true)
        r.bar.field.stringValue = "  open zebramarker  "
        check(r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:))), "Return is taken by the field")
        let typed = r.sent.all.last { $0["type"] as? String == "typed" }
        check(typed?["text"] as? String == "open zebramarker" && typed?["id"] as? String == "t1" && (typed?["pasted"] as? [[Int]])?.isEmpty == true, "the words go as typed")
        check(r.bar.field.stringValue.isEmpty && !r.panel.key && !r.bar.hasKeyboard, "the field is empty and the keyboard is back with the user's app")
        let order = r.types
        check(order.lastIndex(of: "bar").map { $0 < (order.lastIndex(of: "typed") ?? -1) } == true, "the keyboard went back before the words did")
        check(r.sent.all.last { $0["type"] as? String == "bar" }?["focus"] as? Bool == false, "robind heard the focus end")
        check(r.bar.history.rows.map(\.who_) == ["You"] && r.bar.mode == .open, "the bar stays, and the history has the row")
        // Return in an empty field, and in one with blanks.
        let n = r.sent.all.count
        r.bar.field.stringValue = " "
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        check(r.sent.all.count == n, "nothing to send")
        // A steer is "You added", and a task replaces the last one's rows.
        // robind emits typed_ok before the task_state it starts.
        _ = r.link.receive(["type": "typed_ok", "id": "t1", "as": "task"])
        r.state("working", label: "Typing quokkalabel\u{2026}")
        r.bar.field.stringValue = "and wombatanswer"
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        _ = r.link.receive(["type": "typed_ok", "id": "t2", "as": "steer"])
        check(r.bar.history.rows.map(\.who_) == ["You", "Robin", "You added"], "history: \(r.bar.history.rows.map(\.who_))")
        r.state("done", say: "Done wombatanswer")
        r.bar.field.stringValue = "next"
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        check(r.bar.currentFace.status.isEmpty, "a new instruction clears the end of the last task from the bar")
        _ = r.link.receive(["type": "typed_ok", "id": "t3", "as": "task"])
        r.state("working", label: "Opening", id: "h2")
        check(r.bar.history.rows.map(\.text) == ["next", "Opening"], "its own history: \(r.bar.history.rows.map(\.text))")
        r.state("working", label: "Else", id: "h3")
        check(r.bar.history.rows.map(\.text) == ["Else"], "a task that came by voice starts a new history")
    }

    private static func pastedWords() {
        let r = Rig()
        let e = r.bar.editor
        let pb = NSPasteboard(name: NSPasteboard.Name("robin-bar-test-\(UUID().uuidString)"))
        defer { pb.releaseGlobally() }
        e.string = "read "
        e.setSelectedRange(NSRange(location: 5, length: 0))
        pb.clearContents()
        pb.setString("https://x.test/a\nb", forType: .string)
        check(e.readSelection(from: pb, type: .string), "text comes in from the clipboard")
        check(e.string == "read https://x.test/a b", "a line break becomes a space: \(e.string)")
        check(e.pastedRanges == [5..<(5 + 18)], "the pasted part is marked: \(e.pastedRanges)")
        e.insertText("!", replacementRange: NSRange(location: e.string.utf16.count, length: 0))
        check(e.string.hasSuffix("b !") == false && e.string.hasSuffix("!") && e.pastedRanges == [5..<23], "words typed next to it are not pasted: \(e.pastedRanges)")
        pb.clearContents()
        pb.setData(Data([1, 2]), forType: .tiff)
        check(!e.readSelection(from: pb, type: .string), "a picture is not taken")
        let sent = BarText.prepare(e.string, pasted: e.pastedRanges)
        check(sent.text == "read https://x.test/a b!" && sent.pasted == [5..<23], "and goes out with its range")
    }

    private static func robindIsAway() {
        let r = Rig()
        r.bar.open(keyboard: true)
        r.bar.setReconnecting(true)
        r.bar.field.stringValue = "keep this"
        let n = r.sent.all.count
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        check(r.sent.all.count == n && r.bar.field.stringValue == "keep this" && r.panel.key, "Return waits, the words and the keyboard stay")
        check(r.bar.currentFace.status == "Reconnecting\u{2026}", "the bar says so")
        r.bar.daemonConnected()
        check(r.bar.currentFace.status.isEmpty && r.sent.all.last?["focus"] as? Bool == true, "a new robind hears that the bar has the keyboard")
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        check(r.types.last == "typed", "and takes the words")
    }

    private static func theBarTakesNoKeyboard() {
        let r = Rig()
        r.bar.open(keyboard: false)
        for (phase, label) in [("working", "Typing\u{2026}"), ("waiting", ""), ("asking", ""), ("failed", ""), ("done", "")] { r.state(phase, label: label) }
        check(r.panel.keyed == 0 && !r.bar.hasKeyboard, "a question, an OK, an error and the end never take the keyboard")
        r.bar.close()
        r.state("failed")
        check(r.panel.keyed == 0 && r.bar.mode == .closed && r.panel.fronted == 1, "and a closed bar stays closed")
        r.bar.minimiseBar()
        r.bar.open(keyboard: false)
        r.bar.minimiseBar()
        let fronted = r.panel.fronted
        r.state("working", id: "h9")
        r.state("done", id: "h9")
        check(r.bar.mode == .minimised && r.panel.fronted == fronted && r.panel.keyed == 0, "a minimised bar stays minimised when the task ends")
    }

    private static func theClockRunsOnlyWhereItIsSeen() {
        let r = Rig()
        r.state("working", step: 3, ms: 9_000)
        check(!r.bar.hasClockTimer && r.tails.allSatisfy { $0 == nil }, "a closed bar costs no timer")
        r.bar.open(keyboard: false)
        check(r.bar.hasClockTimer, "an open bar counts seconds")
        r.now = r.now.addingTimeInterval(3)
        r.bar.minimiseBar()
        check(r.bar.hasClockTimer && r.tails.last == "Step 3 \u{00B7} 0:12", "a minimised one too, and the mark says step and time: \(String(describing: r.tails.last))")
        r.state("paused", step: 3, ms: 12_000)
        check(!r.bar.hasClockTimer && r.tails.last == "Step 3 \u{00B7} 0:12", "no timer while paused, the time stays")
        r.state("working", step: 4, ms: 12_000)
        r.state("done", step: 4, ms: 15_000)
        check(!r.bar.hasClockTimer && r.tails.last == .some(nil), "no timer and no tail after the end")
        r.bar.open(keyboard: false)
        r.state("working", step: 1, ms: 0, id: "h2")
        r.bar.close()
        check(!r.bar.hasClockTimer && r.tails.last == .some(nil) && r.covers.last == false, "closing it ends the timer")
        check(r.running == [true, false, true, false, true], "the menu knows when a task runs: \(r.running)")
    }

    private static func theButtons() {
        let r = Rig()
        r.bar.open(keyboard: false)
        r.state("paused")
        r.bar.press(.goOn)
        r.bar.press(.stop)
        check(r.sent.all.suffix(2).map { $0["do"] as? String } == ["go_on", "stop"] && r.sent.all.suffix(2).allSatisfy { $0["type"] as? String == "task" }, "Go on and Stop")
        r.state("failed", id: "h1")
        check(r.bar.currentFace.buttons == [.again], "A failed task offers Try again")
        r.bar.press(.again)
        check(r.sent.all.last?["do"] as? String == "again" && r.bar.currentFace.status.isEmpty, "Try again, and the failure leaves the bar")
        r.state("failed", label: "", id: "h2")
        _ = r.link.receive(["type": "task_state", "id": "h3", "phase": "failed", "fix": "sign_in"])
        r.bar.press(.settings)
        check(r.settings == 1, "Settings\u{2026}")
        r.bar.stopTask()
        check(r.sent.all.last?["do"] as? String == "stop", "the menu's Stop task")
    }

    /// Sample the background between the two rows of the rendered panel. A layer snapshot lacks the
    /// window server's blur, so use the same glass over white and near-black as the bar comparison images.
    private static func readableOverLightAndDarkWindows() {
        let r = Rig()
        r.bar.open(keyboard: false)
        defer { r.bar.close() }
        r.state("failed")
        guard let view = r.panel.contentView, let layer = view.layer,
              let message = view.subviews.compactMap({ $0 as? NSTextField }).first(where: {
                  !$0.isHidden && !$0.stringValue.isEmpty && $0.stringValue == r.bar.currentFace.status
              }), let error = message.textColor else {
            check(false, "a failed task has a visible message")
            return
        }
        view.layoutSubtreeIfNeeded()
        view.displayIfNeeded()
        let w = Int(view.bounds.width) * 2, h = Int(view.bounds.height) * 2
        func luminance(_ red: Double, _ green: Double, _ blue: Double) -> Double {
            func linear(_ c: Double) -> Double { c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4) }
            return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
        }
        for white: CGFloat in [1, 0.08] {
            let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            ctx.scaleBy(x: 2, y: 2)
            for color in [NSColor(white: white, alpha: 1), glass] {
                ctx.setFillColor(color.cgColor)
                ctx.fill(view.bounds)
            }
            layer.render(in: ctx)
            let pixel = ctx.data!.assumingMemoryBound(to: UInt8.self).advanced(by: ((h / 2) * w + w / 2) * 4)
            let bg = (0..<3).map { Double(pixel[$0]) / 255 }
            let background = luminance(bg[0], bg[1], bg[2])
            for (label, color) in [("error", error), ("history", barQuiet)] {
                let ink = color.usingColorSpace(.sRGB)!
                let alpha = Double(ink.alphaComponent)
                func over(_ c: CGFloat, _ channel: Int) -> Double { alpha * Double(c) + (1 - alpha) * bg[channel] }
                let text = luminance(over(ink.redComponent, 0), over(ink.greenComponent, 1), over(ink.blueComponent, 2))
                let ratio = (text + 0.05) / (background + 0.05)
                check(ratio >= 4.5, "\(label) contrast over \(white) was \(ratio), expected at least 4.5")
            }
        }
    }

    private static func clicksPassThrough() {
        let r = Rig()
        check(!r.panel.ignoresMouseEvents, "the bar takes clicks")
        r.bar.letClicksThrough()
        check(r.panel.ignoresMouseEvents == false, "a closed bar has nothing to let through")
        r.bar.open(keyboard: false)
        r.bar.letClicksThrough()
        check(r.panel.ignoresMouseEvents && r.bar.letsClicksThrough, "Robin's own click goes through the bar")
        within(0.4) { false }
        r.bar.letClicksThrough()
        within(0.4) { false }
        check(r.panel.ignoresMouseEvents, "a second one extends it: 0.8 s after the first, 0.4 s after the second")
        check(within(1) { !r.panel.ignoresMouseEvents } && !r.bar.letsClicksThrough, "and the bar takes clicks again")
        check(["click", "scroll", "drag", "move"].allSatisfy(BarController.reachesScreen) && !["press", "type", "key", nil].contains { BarController.reachesScreen($0) }, "only actions that reach the screen with the pointer")
    }

    private static func keysAreTakenOrRefused() {
        let r = Rig()
        check(r.bar.applyKey(.open, "ctrl+alt+space") == .on && r.keys.on[.open]?.text == "ctrl+alt+space" && r.bar.openKey?.text == "ctrl+alt+space", "the shortcut")
        check(r.bar.applyKey(.open, "ctrl+alt+space") == .on && r.keys.calls == 1, "the same text is registered once")
        r.keys.taken = ["cmd+space"]
        check(r.bar.applyKey(.open, "cmd+space") == .refused && r.keys.on[.open]?.text == "ctrl+alt+space" && r.bar.openKey?.text == "ctrl+alt+space", "another app has it: the old one stays on")
        check(r.bar.applyKey(.open, "cmd+space") == .refused && r.keys.calls == 3, "and is asked again next time")
        check(r.bar.applyKey(.open, "shift+a") == .notKeys && r.bar.applyKey(.open, "banana") == .notKeys && r.keys.on[.open]?.text == "ctrl+alt+space", "a text that is no shortcut changes nothing")
        check(r.bar.applyKey(.talk, "") == .on && r.keys.on[.talk] == nil, "no key to hold is no key")
        check(r.bar.applyKey(.talk, "alt+space") == .on && r.keys.on[.talk]?.text == "alt+space", "a key to hold")
        check(r.bar.applyKey(.open, "") == .on && r.keys.on[.open] == nil && r.bar.openKey == nil, "no shortcut: the bar opens from the menu only")
    }

    private static func returnEscAndUpInTheField() {
        let r = Rig()
        r.bar.open(keyboard: true)
        check(!r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.moveUp(_:))) && !r.bar.historyIsOpen, "Up with no rows is the field's")
        func esc() { _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.cancelOperation(_:))) }
        r.bar.field.stringValue = "half a thought"
        let n = r.sent.all.count
        esc()
        check(r.bar.field.stringValue.isEmpty && r.bar.mode == .open, "Esc clears the words")
        esc()
        check(r.bar.mode == .closed && !r.panel.key, "and then closes")
        check(r.sent.all.dropFirst(n).allSatisfy { $0["type"] as? String == "bar" }, "the bar itself sends no Esc: one key reaches robind once, from the key monitor")
        r.bar.open(keyboard: true)
        r.state("working", label: "Pressing Save\u{2026}")
        esc()
        check(r.bar.currentFace.status == "Press Esc again to stop", "the first Esc of a task")
        r.now = r.now.addingTimeInterval(0.5)
        esc()
        check(r.bar.currentFace.status == "Pressing Save\u{2026}" && r.bar.mode == .open, "the second one leaves it to robind, which stops the task")
        r.now = r.now.addingTimeInterval(3)
        esc()
        check(r.bar.currentFace.status == "Press Esc again to stop", "and one a long time later is a first again")
        // The first working label has already created a history row.
        r.bar.field.stringValue = ""
        r.bar.field.stringValue = "x"
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        r.state("working", label: "Opening", id: "h5")
        r.state("working", label: "Typing", id: "h5")
        check(r.bar.history.rows.count >= 2, "rows: \(r.bar.history.rows.count)")
        check(r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.moveUp(_:))) && r.bar.historyIsOpen, "Up in an empty field opens it")
    }

    // MARK: the picker

    private static func modelPickerRows() {
        guard let state = try? decoded(healthy()), let choices = state.choices else { return check(false, "the fixture has choices") }
        let rows = BarPick.rows(choices)
        check(rows.map(\.name) == ["Automatic", "Opus", "GPT"], "rows for tasks: \(rows.map(\.name))")
        check(rows[0].ready && rows[0].reason == nil && rows[0].value == nil, "Automatic is ready")
        check(!rows[1].ready && rows[1].reason == "Claude is signed out", "a model that can't answer says why: \(String(describing: rows[1].reason))")
        check(!rows[2].ready && rows[2].reason == "OpenAI needs a key", "a provider without a key: \(String(describing: rows[2].reason))")
        check(BarPick.title(of: nil, in: rows) == "Automatic" && BarPick.title(of: "claude/opus", in: rows) == "Opus" && BarPick.title(of: "claude/sonnet", in: rows) == "sonnet", "what the button says")
        let answersOnly = SettingsState.Choice(value: "x/y", name: "Y", note: "", group: "", ready: true, why: nil, roles: ["answers"])
        check(BarPick.rows([answersOnly]).isEmpty, "a model for answers is not a model for tasks")
        check(TasksTab.menuTitle(rows[1]) == "Opus \u{00B7} Claude is signed out" && TasksTab.menuTitle(rows[0]) == "Automatic", "the settings menu says it too")
    }

    // MARK: cards

    private static func aCardSitsUnderTheBar() {
        func top(_ height: (() -> CGFloat)?) -> CGFloat {
            let card = Card(panel: HiddenPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true))
            card.markHeight = height
            card.show("Done.", ttlMs: 8000, error: false)
            defer { card.hide() }
            return card.panel.frame.maxY
        }
        guard NSScreen.main != nil else { return }
        let mark = top(nil), bar = top { 44 }, two = top { 88 }
        check(mark - bar == 14 && mark - two == 58, "the card is 8 pt under whatever the mark's place holds: \(mark - bar), \(mark - two)")
        check(top { 30 } == mark, "and under the mark as before")
    }
}
