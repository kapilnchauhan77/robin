import AppKit

// The place of the bar, the pull on its glass, the sound level in its dot, the model menu of the menu bar, "Try it" of the Status
// tab. The real controller, mark and cards with made-up displays, an isolated defaults suite and a fake panel: no window comes
// on a screen, no key is taken, no preference of the user's is read or written.

extension Tests {
    static func barPlaceTests() {
        thePlaceIsKept()
        theBarOpensWhereThePointerIs()
        theButtonFollowsAPickFromTheMenuBar()
        aClickIsNotAPull()
        aPullKeepsEverythingElse()
        theGlassHearsThePointer()
        voiceOverCanMoveTheBar()
        theMarkAndTheCardsSitWhereTheBarIs()
        theBarsDotFollowsTheSound()
        theMarksDotFollowsTheSound()
        oneModelMenu()
        tryItFillsTheBar()
        theHeadlineOffersTryIt()
    }

    // 1440 by 900 with a menu bar, a notched display to its left (negative coordinates), and a narrow one.
    private static let wide = BarScreen(frame: CGRect(x: 0, y: 0, width: 1440, height: 900), visible: CGRect(x: 0, y: 0, width: 1440, height: 876), topInset: 0)
    private static let notch = BarScreen(frame: CGRect(x: -1512, y: -40, width: 1512, height: 982), visible: CGRect(x: -1512, y: -40, width: 1512, height: 944), topInset: 38)
    private static let narrow = BarScreen(frame: CGRect(x: 0, y: 0, width: 400, height: 300), visible: CGRect(x: 0, y: 0, width: 400, height: 276), topInset: 0)

    /// A defaults suite of its own, gone when `body` ends.
    private static func suite(_ body: (UserDefaults) -> Void) {
        let name = "robin.test.barplace.\(UUID().uuidString)"
        let d = UserDefaults(suiteName: name)!
        defer { d.removePersistentDomain(forName: name) }
        body(d)
    }

    /// A bar on a made-up display, open without the keyboard.
    private static func opened(_ r: BarRig, on s: BarScreen = wide) {
        r.bar.geometry = { s }
        r.bar.open(keyboard: false)
    }

    private static func event(_ type: NSEvent.EventType, x: CGFloat, in panel: NSPanel) -> NSEvent {
        NSEvent.mouseEvent(with: type, location: NSPoint(x: x, y: 20), modifierFlags: [], timestamp: 0, windowNumber: panel.windowNumber,
                           context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    // MARK: place

    private static func thePlaceIsKept() {
        suite { d in
            let r = BarRig(defaults: d)
            opened(r)
            let top = wide.top - BarController.row
            check(r.bar.anchor == .center && r.panel.frame.minX == 460 && r.panel.frame.minY == top && r.panel.frame.width == 520, "the first time the bar sits in the middle: \(r.panel.frame)")
            r.bar.pull(.down, x: 700)
            r.bar.pull(.moved, x: 400)
            check(r.bar.dragging && r.panel.frame.minX == 160 && r.panel.frame.minY == top, "a pull follows the pointer along the top only: \(r.panel.frame)")
            check(d.string(forKey: BarPlace.key) == nil, "and keeps nothing before it is let go")
            let frames = r.frames
            r.bar.pull(.up, x: 400)
            check(!r.bar.dragging && r.bar.anchor == .left && r.panel.frame.minX == 12 && d.string(forKey: BarPlace.key) == "left", "let go near the left it goes to the left and stays there: \(r.panel.frame)")
            check(r.frames == frames + 1, "the cards are repositioned once")
            r.bar.pull(.down, x: 100)
            r.bar.pull(.moved, x: 5000)
            check(r.panel.frame.minX == 920, "never beyond the display: \(r.panel.frame.minX)")
            r.bar.pull(.up, x: 5000)
            check(r.bar.anchor == .right && r.panel.frame.minX == 908 && d.string(forKey: BarPlace.key) == "right", "the right")
            r.bar.pull(.down, x: 1000)
            r.bar.pull(.moved, x: 700)
            r.bar.pull(.up, x: 700)
            check(r.bar.anchor == .center && r.panel.frame.minX == 460 && d.string(forKey: BarPlace.key) == "center", "and back to the middle")

            // The next start of the app.
            r.bar.setAnchor(.right)
            let again = BarRig(defaults: d)
            opened(again)
            check(again.bar.anchor == .right && again.panel.frame.minX == 908, "a new bar opens where the last one was left")

            // Displays change under an open bar: the place is the same, the coordinates are the new display's.
            again.bar.geometry = { notch }
            again.bar.place()
            check(again.panel.frame.minX == -532 && again.panel.frame.minY == notch.top - BarController.row, "on a display to the left, under the notch: \(again.panel.frame)")
            again.bar.geometry = { narrow }
            again.bar.place()
            check(again.panel.frame.minX == 0, "on a display narrower than the bar: its left edge")
            again.bar.geometry = { wide }
            again.bar.place()
            check(again.panel.frame.minX == 908, "and back")
        }
        suite { d in
            d.set("middle", forKey: BarPlace.key)
            let r = BarRig(defaults: d)
            opened(r)
            check(r.bar.anchor == .center && r.panel.frame.minX == 460, "a kept word nobody knows is the middle")
        }
    }

    private static func theBarOpensWhereThePointerIs() {
        let r = BarRig()
        var calls = 0
        r.bar.beforeOpen = { calls += 1 }
        r.bar.open(keyboard: false)
        r.bar.open(keyboard: true)
        check(calls == 1, "the mark is asked once, when the bar comes from closed, and not again while it is open: \(calls)")
        r.bar.close()
        r.bar.open(keyboard: false)
        check(calls == 2, "and again the next time it opens")
        r.bar.minimiseBar()
        r.bar.open(keyboard: false)
        check(calls == 2, "a minimised bar comes back where its mark is")
    }

    private static func theButtonFollowsAPickFromTheMenuBar() {
        guard let state = try? decoded(healthy()), let choices = state.choices else { return check(false, "the fixture has choices") }
        let r = BarRig()
        var picked: String?
        r.bar.picker = BarPicker(rows: { BarPick.rows(choices) }, picked: { picked }, pick: { picked = $0 })
        r.bar.geometry = { wide }
        r.bar.open(keyboard: false)
        func title() -> String? {
            for case let b as BarButton in r.panel.contentView?.subviews ?? [] {
                if case .model(let t) = b.kind { return t }
            }
            return nil
        }
        check(title() == "Automatic", "the button says Automatic: \(title() ?? "none")")
        picked = "claude/opus"
        check(title() == "Automatic", "the pick changed elsewhere: the button does not know yet")
        r.bar.pickerChanged()
        check(title() == "Opus", "the menu bar says so, and the button follows: \(title() ?? "none")")
    }

    private static func aClickIsNotAPull() {
        suite { d in
            let r = BarRig(defaults: d)
            opened(r)
            let frames = r.frames, was = r.panel.frame
            r.bar.pull(.down, x: 700)
            r.bar.pull(.moved, x: 702)
            r.bar.pull(.moved, x: 698)
            r.bar.pull(.up, x: 698)
            check(!r.bar.dragging && r.panel.frame == was && r.frames == frames && d.string(forKey: BarPlace.key) == nil, "a click on the glass moves and keeps nothing")
            // A bar that is closed hears nothing, and one that closes during a pull ends it.
            let c = BarRig(defaults: d)
            c.bar.geometry = { wide }
            c.bar.pull(.down, x: 700)
            c.bar.pull(.moved, x: 300)
            c.bar.pull(.up, x: 300)
            check(c.bar.anchor == .center && d.string(forKey: BarPlace.key) == nil, "a closed bar can not be pulled")
            opened(c)
            c.bar.pull(.down, x: 700)
            c.bar.pull(.moved, x: 300)
            c.bar.close()
            check(!c.bar.dragging, "closing ends the pull")
            c.bar.open(keyboard: false)
            c.bar.pull(.up, x: 300)
            check(c.bar.anchor == .center && c.panel.frame.minX == 460 && d.string(forKey: BarPlace.key) == nil, "and a let-go that comes after changes nothing")
            c.bar.pull(.moved, x: 200)
            check(!c.bar.dragging && c.panel.frame.minX == 460, "nor does a move without a press")
        }
    }

    private static func aPullKeepsEverythingElse() {
        // The keyboard stays where it was: a pull is no click into the field.
        for keyboard in [true, false] {
            let r = BarRig()
            r.bar.geometry = { wide }
            r.bar.open(keyboard: keyboard)
            r.bar.field.stringValue = "half a thought"
            let keyed = r.panel.keyed, sent = r.sent.all.count, key = r.panel.key
            r.bar.pull(.down, x: 700)
            r.bar.pull(.moved, x: 300)
            r.bar.pull(.up, x: 300)
            check(r.panel.keyed == keyed && r.panel.key == key && r.bar.hasKeyboard == keyboard && r.sent.all.count == sent, "a pull with keyboard \(keyboard) neither takes it nor gives it back, and tells robind nothing")
            check(r.bar.field.stringValue == "half a thought" && r.bar.mode == .open, "the words stay")
        }
        // The bar grows a row during a pull: it keeps its left edge, and lands on the anchor at the end.
        let r = BarRig()
        opened(r)
        r.bar.pull(.down, x: 700)
        r.bar.pull(.moved, x: 400)
        r.state("working", label: "Typing\u{2026}")
        check(r.panel.frame.minX == 160 && r.panel.frame.height == BarController.row * 2 && r.panel.frame.maxY == wide.top, "a second row under a pull does not throw the bar back: \(r.panel.frame)")
        r.bar.pull(.up, x: 400)
        check(r.bar.anchor == .left && r.panel.frame.minX == 12 && r.panel.frame.maxY == wide.top, "and the let-go lands it")
        // Every control is a control, not glass.
        r.state("done", step: 3)
        let view = r.panel.contentView!
        view.layoutSubtreeIfNeeded()
        let controls: [NSView] = view.subviews.filter { !$0.isHidden && $0.frame.width > 0 && !($0 is NSScrollView) && !($0 is NSTextField && ($0 as! NSTextField).isEditable == false) }
        check(controls.count >= 3, "the field, the model and the microphone are there: \(controls.count)")
        for c in controls {
            let hit = view.hitTest(NSPoint(x: c.frame.midX, y: c.frame.midY))
            check(hit != nil && !(hit is BarGlass), "\(type(of: c)) takes its own press")
        }
        check(view.hitTest(NSPoint(x: 2, y: 2)) is BarGlass, "the corner is glass")
    }

    private static func theGlassHearsThePointer() {
        suite { d in
            let r = BarRig(defaults: d)
            opened(r)
            guard let glass = r.panel.contentView as? BarGlass else { return check(false, "the bar's view is its glass") }
            check(glass.acceptsFirstMouse(for: nil) && !glass.mouseDownCanMoveWindow, "it takes the first press and leaves the window where AppKit would not move it")
            // Screen x is the window's x plus where in the window the pointer is.
            glass.mouseDown(with: event(.leftMouseDown, x: 100, in: r.panel))
            glass.mouseDragged(with: event(.leftMouseDragged, x: 60, in: r.panel))
            check(r.bar.dragging && r.panel.frame.minX == 420, "dragged 40 points to the left: \(r.panel.frame.minX)")
            glass.mouseDragged(with: event(.leftMouseDragged, x: 100, in: r.panel))
            check(r.panel.frame.minX == 420, "the pointer is where it was in the bar, so the bar stays: \(r.panel.frame.minX)")
            glass.mouseDragged(with: event(.leftMouseDragged, x: -190, in: r.panel))
            glass.mouseUp(with: event(.leftMouseUp, x: -190, in: r.panel))
            check(r.bar.anchor == .left && r.panel.frame.minX == 12 && d.string(forKey: BarPlace.key) == "left", "let go: the left")

            // The status text is no control: a pull that starts on it moves the bar.
            r.state("working", label: "Pressing Save\u{2026}")
            guard let label = r.panel.contentView?.subviews.compactMap({ $0 as? NSTextField }).first(where: { !$0.isHidden && $0.stringValue == "Pressing Save\u{2026}" }) else { return check(false, "the status is a label") }
            let x = r.panel.frame.minX
            label.mouseDown(with: event(.leftMouseDown, x: 100, in: r.panel))
            label.mouseDragged(with: event(.leftMouseDragged, x: 140, in: r.panel))
            check(r.bar.dragging && r.panel.frame.minX == x + 40, "a pull that starts on the status moves the bar too: \(r.panel.frame.minX) from \(x)")
            label.mouseUp(with: event(.leftMouseUp, x: 100, in: r.panel))
        }
    }

    private static func voiceOverCanMoveTheBar() {
        suite { d in
            let r = BarRig(defaults: d)
            opened(r)
            @MainActor func names() -> [String] { r.panel.accessibilityCustomActions()?.map(\.name) ?? [] }
            @MainActor func perform(_ name: String) -> Bool { r.panel.accessibilityCustomActions()?.first { $0.name == name }?.handler?() ?? false }
            check(names() == ["Move bar left", "Move bar right"], "from the middle: left and right: \(names())")
            check(perform("Move bar right") && r.bar.anchor == .right && r.panel.frame.minX == 908 && d.string(forKey: BarPlace.key) == "right", "right")
            check(names() == ["Move bar left", "Move bar to center"], "the place it is at is not offered: \(names())")
            check(perform("Move bar to center") && r.panel.frame.minX == 460 && perform("Move bar left") && r.panel.frame.minX == 12, "centre, left")
        }
    }

    // MARK: the mark and the cards

    private static func theMarkAndTheCardsSitWhereTheBarIs() {
        guard let s = NSScreen.screens.last, let main = NSScreen.main else { return }
        for anchor in BarAnchor.allCases {
            let r = MarkRig()
            r.mark.anchor = { anchor }
            r.mark.fromDaemon(state: "heard", label: "opening the file")
            let f = r.panel.frame
            let at: Bool = switch anchor {
            case .left: abs(f.minX - (s.visibleFrame.minX + 12)) <= 1
            case .center: abs(f.midX - s.frame.midX) <= 1
            case .right: abs(f.maxX - (s.visibleFrame.maxX - 12)) <= 1
            }
            check(at, "the mark sits at \(anchor), where the bar was left: \(f)")
            r.mark.fromDaemon(state: "idle", label: nil)
        }
        let idle = MarkRig()
        idle.mark.followPointer()
        check(idle.mark.currentScreen.map(Coords.displayID) == Coords.displayID(s), "the bar opens where the pointer is, not where the mark last was")
        // Simulate crossing from the wide display to its left neighbour. Even on a single display,
        // a fresh pointer lookup would retarget the active mark on a dual-display Mac.
        let panel = MarkPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true)
        var pointer = NSPoint(x: wide.frame.midX, y: wide.frame.midY)
        var picks: [Int?] = []
        let busy = PresenceMark(panel: panel, pointer: {
            picks.append(BarPlace.screen(at: pointer, in: [wide.frame, notch.frame]))
            return pointer
        }, watchDrags: false)
        busy.fromDaemon(state: "heard", label: "now")
        let stays = busy.currentScreen.map(Coords.displayID)
        pointer = NSPoint(x: notch.frame.midX, y: notch.frame.midY)
        busy.followPointer()
        check(picks == [0] && busy.currentScreen.map(Coords.displayID) == stays, "an active task stays on its original display")
        busy.covered = true
        busy.followPointer()
        check(picks == [0, 1], "once hidden, the mark can follow the pointer to the other display")

        busy.fromDaemon(state: "idle", label: nil)
        busy.covered = false
        busy.setAmbient(true)
        pointer = NSPoint(x: wide.frame.midX, y: wide.frame.midY)
        picks.removeAll()
        busy.followPointer()
        check(picks == [0], "a resting dot follows the pointer when the bar opens on another display")

        func card(_ a: BarAnchor?) -> NSRect {
            let card = Card(panel: HiddenPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true))
            card.anchor = a.map { x in { x } }
            card.show("Done.", ttlMs: 8000, error: false)
            defer { card.hide() }
            return card.panel.frame
        }
        check(abs(card(nil).midX - main.frame.midX) <= 1 && abs(card(.center).midX - main.frame.midX) <= 1, "a card is in the middle until the bar is moved")
        check(abs(card(.left).minX - (main.visibleFrame.minX + 12)) <= 1 && abs(card(.right).maxX - (main.visibleFrame.maxX - 12)) <= 1, "and sits under the bar at either side")
    }

    // MARK: sound level

    private static func heard(_ r: BarRig, _ text: String = "open the calendar") {
        _ = r.link.receive(["type": "heard", "utt": 1, "text": text, "stage": "live"])
    }

    private static func theBarsDotFollowsTheSound() {
        let r = BarRig()
        var wants: [Bool] = []
        r.bar.onWantsLevel = { wants.append($0) }
        heard(r)
        r.bar.level(1)
        check(wants.isEmpty && !r.bar.isListeningToLevel && r.bar.dotScale == 1, "a closed bar listens to nothing")
        r.bar.geometry = { wide }
        r.bar.open(keyboard: false)
        check(wants == [true] && r.bar.isListeningToLevel && r.bar.currentFace.dot == .listening, "an open bar that shows words asks for the level, once")
        r.bar.level(0.5)
        check(r.bar.dotScale == 1.375, "the dot grows with the sound: \(r.bar.dotScale)")
        r.bar.level(1)
        check(r.bar.dotScale == 1.75, "the loudest: \(r.bar.dotScale)")
        r.bar.level(0)
        check(r.bar.dotScale == 1, "a quiet room: its own size")
        r.bar.level(1)
        r.state("working", label: "Typing\u{2026}")
        check(wants == [true, false] && !r.bar.isListeningToLevel && r.bar.dotScale == 1, "the task starts: no more level, the dot is its own size again: \(wants) \(r.bar.dotScale)")
        r.bar.level(1)
        check(r.bar.dotScale == 1, "a level that is still on its way is dropped")

        let quiet = BarRig()
        var asked = false
        quiet.bar.onWantsLevel = { _ in asked = true }
        quiet.bar.geometry = { wide }
        quiet.bar.open(keyboard: false)
        quiet.state("working")
        quiet.state("done", id: "h1")
        check(!asked, "an idle bar, a task and its end ask for nothing")

        let closes = BarRig()
        var seen: [Bool] = []
        closes.bar.onWantsLevel = { seen.append($0) }
        closes.bar.geometry = { wide }
        closes.bar.open(keyboard: false)
        heard(closes)
        closes.bar.level(1)
        closes.bar.close()
        check(seen == [true, false] && closes.bar.dotScale == 1, "closing the bar ends it: \(seen)")
        closes.bar.open(keyboard: false)
        check(seen == [true, false, true], "and it opens still listening to the words")

        let still = BarRig(reduceMotion: true)
        var reduced: [Bool] = []
        still.bar.onWantsLevel = { reduced.append($0) }
        still.bar.geometry = { wide }
        still.bar.open(keyboard: false)
        heard(still)
        for v: Float in [0, 0.5, 1] { still.bar.level(v) }
        check(reduced == [true] && still.bar.dotScale == 1, "with Reduce Motion the dot does not move")
    }

    private static func theMarksDotFollowsTheSound() {
        let r = MarkRig()
        var wants: [Bool] = []
        r.mark.onWantsLevel = { wants.append($0) }
        r.mark.fromDaemon(state: "heard", label: "hello")
        r.mark.fromDaemon(state: "acting", label: "Opening")
        r.mark.level(1)
        check(wants.isEmpty && r.mark.dotScale == 1, "only a listening mark asks")
        r.mark.fromDaemon(state: "listening", label: "Listening\u{2026}")
        check(wants == [true] && r.mark.isListeningToLevel, "listening: it asks")
        r.mark.level(0.5)
        check(r.mark.dotScale == 1.375, "the dot grows: \(r.mark.dotScale)")
        r.cover(true)
        check(wants == [true, false] && r.mark.dotScale == 1, "the open bar covers it, and the bar has its own dot: \(wants)")
        r.mark.level(1)
        check(r.mark.dotScale == 1, "a level that comes late is dropped")
        r.cover(false)
        check(wants == [true, false, true], "the bar closes: it listens again")
        r.mark.paused = true
        check(wants == [true, false, true, false] && r.mark.dotScale == 1, "a pause ends it: \(wants)")
        r.mark.paused = false
        r.mark.fromDaemon(state: "listening", label: nil)
        r.mark.level(1)
        r.mark.fromDaemon(state: "idle", label: nil)
        check(wants.last == false && r.mark.dotScale == 1 && !r.mark.isListeningToLevel, "idle: nobody looks")

        let still = MarkRig(reduceMotion: true)
        still.mark.fromDaemon(state: "listening", label: nil)
        still.mark.level(1)
        check(still.mark.dotScale == 1, "with Reduce Motion the dot does not move")
    }

    // MARK: the menu bar and the Status tab

    private final class Target: NSObject {
        @objc func pick(_ i: NSMenuItem) {}
    }

    private static func oneModelMenu() {
        guard let state = try? decoded(healthy()), let choices = state.choices else { return check(false, "the fixture has choices") }
        let rows = BarPick.rows(choices)
        let target = Target()
        let menu = NSMenu()
        ModelMenu.fill(menu, rows: rows, picked: nil, target: target, action: #selector(Target.pick(_:)))
        check(menu.items.count == rows.count + 1 && menu.items.dropFirst().map { $0.title.split(separator: "\n").first.map(String.init) } == rows.map(\.name), "a heading and the rows of the bar's button: \(menu.items.map(\.title))")
        check(menu.items.dropFirst().map(\.isEnabled) == rows.map(\.ready) && !menu.autoenablesItems, "a row that is not ready is grey, and the menu does not wake it")
        check(menu.items.dropFirst().map(\.state) == [.on, .off, .off], "the pick has the tick: Automatic when nothing is picked")
        check(menu.items[2].attributedTitle?.string.contains("Claude is signed out") == true, "and says why: \(menu.items[2].attributedTitle?.string ?? "")")
        check(menu.items.dropFirst().map { $0.representedObject as? String } == ["", "claude/opus", rows[2].value ?? ""], "each row carries its value, Automatic an empty one")
        ModelMenu.fill(menu, rows: rows, picked: "claude/opus", target: target, action: #selector(Target.pick(_:)))
        check(menu.items.count == rows.count + 1 && menu.items.dropFirst().map(\.state) == [.off, .on, .off], "filled again it holds the rows once, with the new tick")
        ModelMenu.fill(menu, rows: [], picked: nil, target: target, action: #selector(Target.pick(_:)))
        check(menu.items.count == 1, "no rows: the heading only")
    }

    private static func tryItFillsTheBar() {
        // The way a user goes: Try it, look at the words, Return.
        let r = BarRig()
        check(r.bar.prefill("open Calculator") == .put && r.bar.mode == .open, "the bar opens with the words in it")
        check(r.bar.field.stringValue == "open Calculator" && r.bar.editor.string == "open Calculator" && r.bar.editor.pastedRanges.isEmpty, "typed there, not pasted")
        check(r.panel.keyed == 1 && r.bar.hasKeyboard && !r.types.contains("typed"), "it has the keyboard and nothing is sent")
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        let typed = r.sent.all.filter { $0["type"] as? String == "typed" }
        check(typed.count == 1 && typed.first?["text"] as? String == "open Calculator", "only Return sends it, once")

        // A draft of the user's is theirs.
        let d = BarRig()
        d.bar.open(keyboard: true)
        d.bar.field.stringValue = "my own words"
        d.bar.editor.string = "my own words"
        check(d.bar.prefill("open Calculator") == .keptDraft && d.bar.field.stringValue == "my own words" && d.bar.editor.string == "my own words", "a draft stays")
        d.bar.field.stringValue = " "
        d.bar.editor.string = " "
        check(d.bar.prefill("open Calculator") == .keptDraft && d.bar.field.stringValue == " ", "even one that is a space")
        check(!d.types.contains("typed"), "nothing was sent")

        // A task and an approval are shown, and nothing is written.
        for phase in ["working", "paused", "waiting", "asking"] {
            let t = BarRig()
            t.state(phase)
            check(t.bar.prefill("open Calculator") == .busy && t.bar.mode == .open && t.bar.field.stringValue.isEmpty && t.panel.keyed == 0 && !t.bar.hasKeyboard, "a \(phase) task: the bar shows it, with no words and no keyboard")
        }
        let a = BarRig()
        a.bar.approvalUp = { true }
        check(a.bar.prefill("open Calculator") == .busy && a.bar.mode == .open && a.bar.field.stringValue.isEmpty && a.panel.keyed == 0, "an approval card: the same")
        a.bar.approvalUp = { false }
        check(a.bar.prefill("open Calculator") == .put, "and once it is answered the words go in")
        for phase in ["done", "stopped", "failed"] {
            let e = BarRig()
            e.state(phase)
            check(e.bar.prefill("open Calculator") == .put && e.bar.field.stringValue == "open Calculator", "after a task that ended (\(phase)) the words go in")
        }
        let twice = BarRig()
        twice.bar.prefill("open Calculator")
        check(twice.bar.prefill("open Calculator") == .keptDraft && twice.bar.field.stringValue == "open Calculator", "pressing Try it twice changes nothing")
    }

    private static func theHeadlineOffersTryIt() {
        typealias Facts = Headline.Facts
        func facts(_ edit: (inout [String: Any]) -> Void = { _ in }) -> Facts {
            Facts(state: try? decoded(change(healthy(), edit)), minuteOfDay: 600, screen: true, accessibility: true, tryWords: "open Calculator")
        }
        func ai(_ answering: String, _ codex: String, _ claude: String = "ready") -> (inout [String: Any]) -> Void {
            { $0["ai"] = ["answering": answering, "codex": ["state": codex], "claude": ["state": claude]] }
        }
        let tryIt = ActButton(title: "Try it", act: .tryBar)
        check(Headline.of(facts()).code == 14 && Headline.of(facts()).button == tryIt, "ready: Robin listens, both permissions, an AI: Try it")
        var f = facts(); f.screen = false
        check(Headline.of(f).code == 14 && Headline.of(f).button == nil, "without Screen Recording: no Try it")
        f = facts(); f.accessibility = false
        check(Headline.of(f).button == nil, "without Accessibility: none")
        f = facts(); f.tryWords = nil
        check(Headline.of(f).code == 14 && Headline.of(f).button == nil, "without a sample: none")
        let other = facts(ai("claude", "limit"))
        check(Headline.of(other).code == 12 && Headline.of(other).button == tryIt, "another AI answers: still ready")
        f = facts { $0["rules"] = change($0["rules"] as! [String: Any]) { $0["quiet_now"] = true } }; f.minuteOfDay = 23 * 60
        check(Headline.of(f).code == 13 && Headline.of(f).button == tryIt, "quiet hours: Robin still answers")
        // Everything that is not ready keeps its own button.
        f = facts(); f.mic = .notAsked
        check(Headline.of(f).button?.act == .allowMicrophone, "no microphone: Allow microphone")
        f = facts(); f.paused = true
        check(Headline.of(f).code == 8 && Headline.of(f).button == nil, "paused")
        let none = Headline.of(facts(ai("none", "signed_out", "not_installed")))
        check(none.code == 10 && none.button?.act == .signIn(.codex), "no AI: Sign in")
        f = facts { $0["settings_file"] = ["state": "unreadable", "in_use": "none", "rev": ""] }
        check(Headline.of(f).code == 11 && Headline.of(f).button?.act == .showSettings, "settings that can't be read")
        f = facts(); f.restarting = true
        check(Headline.of(f).button == nil, "restarting")

        // The words are the sample of the language Robin hears.
        check(Headline.sample(in: nil) == "open Calculator", "English")
        func tongue(_ open: [String]) -> Tongue {
            Tongue(code: "de", locales: ["de-DE"], englishName: "German", ownName: "Deutsch", spaced: true, names: ["robin"], sayYes: "ja", stop: ["stopp"], no: ["nein"],
                   wait: ["warte"], goOn: ["weiter"], open: open, checked: true)
        }
        check(Headline.sample(in: tongue(["\u{00D6}ffne {}", "starte {}"])) == "\u{00D6}ffne Calculator", "German: its own words, not the English ones")
        check(Headline.sample(in: tongue([])) == nil && Headline.sample(in: tongue(["\u{00D6}ffne"])) == nil && Headline.sample(in: tongue(["\u{00D6}ffne", "starte {}"])) == "starte Calculator", "a table with no way to name an app: no sample, and no English one")

        // The line that teaches the shortcut is the one that is on.
        let m = SettingsModel(files: nil)
        check(m.shortcutLine == "Or press \u{2303}\u{2325}Space and type.", "the default: \(m.shortcutLine ?? "none")")
        m.shortcutIs("cmd+shift+k")
        check(m.shortcutLine == "Or press \u{21E7}\u{2318}K and type.", "the one the app registered: \(m.shortcutLine ?? "none")")
        m.shortcutIs("")
        check(m.shortcutLine == nil, "none: nothing to teach")
        m.shortcutIs("banana")
        check(m.shortcutLine == nil, "a text that is no shortcut: nothing to teach")

        // Try it puts the words in the bar, once, and only when there are words.
        var put: [String] = []
        m.tryBar = { put.append($0) }
        m.perform(.tryBar)
        check(put == ["open Calculator"], "the headline button: \(put)")
    }
}
