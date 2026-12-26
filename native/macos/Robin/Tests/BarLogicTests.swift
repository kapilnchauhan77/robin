import Foundation

// What the command bar decides with no window: the words of every state (docs/ui.md 3.4), Return, Esc and Up, how typed and
// pasted words go out, the clock, the history and the shortcut keys. Nothing here opens a window or a key.

extension Tests {
    static func barLogicTests() {
        theWordsOfEveryState()
        returnEscAndUp()
        typedWordsAndPastedRanges()
        theClock()
        theHistory()
        shortcutKeys()
        theThreePlaces()
        pullingTheGlass()
        theDotFollowsTheSound()
        whoLooksAtTheLevel()
    }

    private static func task(_ phase: String, label: String = "", step: Int = 3, ms: Double = 12_000, fix: String? = nil, say: String? = nil) -> TaskState {
        var m: [String: Any] = ["id": "h1", "phase": phase, "label": label, "step": step, "max": 40, "actions": 5, "ms": ms, "first_ms": 1400.0]
        if let fix { m["fix"] = fix }
        if let say { m["say"] = say }
        return TaskState(m)!
    }

    private static func face(_ t: TaskState?, typing: Bool = false, esc: Bool = false, away: Bool = false, heard: String? = nil) -> BarFace {
        BarFace.of(.init(task: t, typing: typing, escArmed: esc, reconnecting: away, heard: heard))
    }

    static func theWordsOfEveryState() {
        let idle = face(nil)
        check(idle.status.isEmpty && idle.placeholder == "What should I do?" && idle.buttons.isEmpty && idle.model && !idle.twoRows, "idle: one line, the model")
        let heard = face(nil, heard: "open the calendar")
        check(heard.status == "open the calendar" && heard.dot == .listening && heard.placeholder == "What should I do?", "listening shows the live words")
        let working = face(task("working", label: "Pressing Save\u{2026}"))
        check(working.status == "Pressing Save\u{2026}" && working.placeholder == "Add to this task\u{2026}" && working.buttons == [.stop] && !working.model && working.clock && working.spinning, "working")
        check(face(task("working")).status == "Working\u{2026}", "working without words")
        check(face(task("paused_short", label: "Paused. Going on in 3 s")).status == "Paused. Going on in 3 s" && face(task("paused_short", label: "Paused. Going on in 3 s")).buttons == [.stop], "paused, goes on by itself")
        let paused = face(task("paused"))
        check(paused.status == "Paused" && paused.buttons == [.goOn, .stop], "paused until told")
        let typing = face(task("working"), typing: true)
        check(typing.status == "Paused while you type" && typing.buttons == [.stop] && typing.placeholder == "Add to this task\u{2026}", "typing in the bar pauses")
        check(face(task("done"), typing: true).status == "Done", "typing after the end is not a pause")
        let ok = face(task("waiting"))
        check(ok.status == "Waiting for your OK" && ok.placeholder == "Or type what to do instead\u{2026}" && ok.buttons == [.stop], "an OK")
        let ask = face(task("asking"))
        check(ask.status == "Waiting for your answer" && ask.placeholder == "Type your answer\u{2026}", "a question")
        check(face(task("working"), esc: true).status == "Press Esc again to stop" && face(task("waiting"), esc: true).buttons == [.stop], "Esc pressed once")
        check(face(task("done"), esc: true).status == "Done", "Esc says nothing about a task that has ended")
        let done = face(task("done"))
        check(done.status == "Done" && done.placeholder == "What next?" && done.buttons.isEmpty && done.model && done.clock && !done.spinning, "done")
        let stopped = face(task("stopped"))
        check(stopped.status == "Stopped." && stopped.buttons == [.again] && stopped.model, "stopped")
        check(face(task("failed")).status == "Couldn\u{2019}t finish" && face(task("failed")).buttons == [.again] && face(task("failed")).failed, "failed, nothing to fix in Settings")
        check(face(task("failed", fix: "sign_in")).buttons == [.again, .settings], "failed, fixed in Settings")
        let limit = face(task("limit", step: 40))
        check(limit.status == "I did 40 steps. Go on?" && limit.buttons == [.goOn, .stop] && limit.placeholder == "What next?", "the step limit asks")
        let away = face(task("working"), away: true)
        check(away.status == "Reconnecting\u{2026}" && away.buttons.isEmpty && !away.model, "robind is away")
        check(face(nil, away: true).placeholder == "What should I do?" && face(task("done"), away: true).placeholder == "What next?", "the field stays")
        // Every phase has a face, and a model button only where no task runs.
        for p in ["working", "paused_short", "paused", "waiting", "asking", "limit", "done", "stopped", "failed"] {
            let f = face(task(p)), ended = ["done", "stopped", "failed"].contains(p)
            check(f.model == ended && f.twoRows, "\(p): the model is picked between tasks")
            check(ended || f.buttons.contains(.stop), "\(p): a running task can be stopped")
        }
    }

    static func returnEscAndUp() {
        check(BarKeys.returnKey(text: "open Safari", reconnecting: false) == .send, "Return sends")
        check(BarKeys.returnKey(text: "  \n ", reconnecting: false) == .nothing && BarKeys.returnKey(text: "", reconnecting: false) == .nothing, "Return in an empty field")
        check(BarKeys.returnKey(text: "open Safari", reconnecting: true) == .wait, "Return waits for robind, and the words stay")
        check(BarKeys.returnKey(text: "", reconnecting: true) == .nothing, "and nothing waits when there are none")
        check(BarKeys.esc(card: true, running: true, armedFor: nil, textEmpty: false) == .card, "an OK card takes Esc")
        check(BarKeys.esc(card: false, running: true, armedFor: nil, textEmpty: true) == .arm, "the first Esc of a task")
        check(BarKeys.esc(card: false, running: true, armedFor: 0.4, textEmpty: true) == .stop, "the second one within a second")
        check(BarKeys.esc(card: false, running: true, armedFor: 1.0, textEmpty: true) == .stop && BarKeys.esc(card: false, running: true, armedFor: 1.2, textEmpty: true) == .arm, "a second later it is a first one again")
        check(BarKeys.esc(card: false, running: false, armedFor: nil, textEmpty: false) == .clear, "Esc clears the words")
        check(BarKeys.esc(card: false, running: false, armedFor: nil, textEmpty: true) == .close, "and then closes")
        check(BarKeys.esc(card: false, running: false, armedFor: 0.2, textEmpty: true) == .close, "an old first Esc is no part of it")
        check(BarKeys.upOpensHistory(text: "", rows: 2) && !BarKeys.upOpensHistory(text: "a", rows: 2) && !BarKeys.upOpensHistory(text: "", rows: 0), "Up in an empty field, with rows")
    }

    static func typedWordsAndPastedRanges() {
        var r = BarText.prepare("  open Safari \n", pasted: [])
        check(r.text == "open Safari" && r.pasted.isEmpty, "trimmed")
        // Two spaces come off the start: every range moves two to the left.
        r = BarText.prepare("  go to https://x.test now", pasted: [8..<20])
        check(r.text == "go to https://x.test now" && r.pasted == [6..<18], "a range moves with the trim: \(r.pasted)")
        r = BarText.prepare("  ab  ", pasted: [0..<2, 2..<3, 5..<6])
        check(r.text == "ab" && r.pasted == [0..<1], "ranges in the trimmed space go: \(r.pasted)")
        // Unicode scalars, not characters: a flag is two.
        let flag = "\u{1F1E9}\u{1F1EA}"
        r = BarText.prepare("a\(flag)b", pasted: [1..<3])
        check(r.text == "a\(flag)b" && r.pasted == [1..<3] && r.text.unicodeScalars.count == 4, "ranges count scalars")
        let long = String(repeating: "x", count: 4100)
        r = BarText.prepare(long, pasted: [10..<4100, 4005..<4010])
        check(r.text.unicodeScalars.count == BarText.limit && r.pasted == [10..<4000], "at most 4000, ranges cut with it: \(r.pasted)")
        check(BarText.prepare("   ", pasted: [0..<3]).text.isEmpty && BarText.prepare("   ", pasted: [0..<3]).pasted.isEmpty, "nothing left, nothing marked")
    }

    static func theClock() {
        check(BarClock.text(step: 3, seconds: 12) == "Step 3 \u{00B7} 0:12" && BarClock.text(step: 0, seconds: 0) == "Step 1 \u{00B7} 0:00", "step and time")
        check(BarClock.text(step: 12, seconds: 754) == "Step 12 \u{00B7} 12:34" && BarClock.text(step: 1, seconds: 3725) == "Step 1 \u{00B7} 1:02:05", "minutes and hours")
        check(BarClock.seconds(ms: 12_400, since: 2.6, working: true) == 15 && BarClock.seconds(ms: 12_400, since: 2.6, working: false) == 12, "the app counts on only while it works")
        check(BarClock.seconds(ms: 5_000, since: -3, working: true) == 5 && BarClock.seconds(ms: -9, since: 0, working: true) == 0, "never backwards")
        check(BarClock.first(ms: 1_400) == "First action 1.4 s" && BarClock.first(ms: nil) == nil, "the tooltip")
        check(BarClock.stay(words: 0) == 8 && BarClock.stay(words: 28) == 8 && BarClock.stay(words: 70) == 20 && BarClock.stay(words: 5000) == 30, "how long Done stays")
    }

    static func theHistory() {
        var h = BarHistory()
        h.typed(id: "t1", "open Mail")
        h.taken(id: "t1", as: .task)
        h.robin("Opening Mail\u{2026}")
        h.robin("Opening Mail\u{2026}")
        h.typed(id: "t2", "and archive the first one")
        h.taken(id: "t2", as: .steer)
        check(h.rows.map(\.who_) == ["You", "Robin", "You added"] && h.rows.map(\.text) == ["open Mail", "Opening Mail\u{2026}", "and archive the first one"], "rows: \(h.rows.map(\.who_))")
        check(h.chevron && !BarHistory().chevron, "the chevron needs two rows")
        h.robin("Done")
        h.typed(id: "t3", "now something else")
        h.taken(id: "t3", as: .task)
        check(h.rows.map(\.text) == ["now something else"], "words that begin a task replace the last task")
        h.taken(id: "unknown", as: .task)
        check(h.rows.count == 1, "an id nobody knows changes nothing")
        for i in 0..<250 { h.robin("line \(i)") }
        check(h.count == BarHistory.cap && h.rows.last?.text == "line 249", "200 rows, the newest kept")
        h.robin("line 249")
        check(h.count == BarHistory.cap, "a line twice in a row is one")
        h.clear()
        check(h.count == 0, "cleared")
    }

    static func shortcutKeys() {
        let s = Shortcut("ctrl+alt+space")
        check(s?.mods == [.ctrl, .alt] && s?.key == "space" && s?.keyCode == 49 && s?.text == "ctrl+alt+space" && s?.symbols == "\u{2303}\u{2325}Space", "the default")
        check(Shortcut("cmd+shift+k")?.symbols == "\u{21E7}\u{2318}K" && Shortcut("CMD+K")?.text == "cmd+k", "symbols, and any case")
        check(Shortcut("") == nil && Shortcut("space") == nil && Shortcut("shift+a") == nil && Shortcut("ctrl+alt") == nil, "no keys, no modifier, shift alone")
        check(Shortcut("ctrl+a+b") == nil && Shortcut("ctrl+nokey") == nil && Shortcut("ctrl++space") == nil, "one key, a key that exists")
        check(Shortcut("ctrl+f5")?.keyCode == 96 && Shortcut("alt+up")?.symbols == "\u{2325}\u{2191}", "function and arrow keys")
        check(Shortcut(keyCode: 49, mods: [.ctrl, .alt])?.text == "ctrl+alt+space", "from a key press")
        check(Shortcut(keyCode: 49, mods: [.shift]) == nil && Shortcut(keyCode: 49, mods: []) == nil && Shortcut(keyCode: 9999, mods: [.cmd]) == nil, "a press without Control, Option or Command, or of an unknown key")
        for name in Shortcut.names.keys.sorted() {
            let t = "ctrl+alt+shift+cmd+" + name
            check(Shortcut(t)?.text == t.replacingOccurrences(of: "ctrl+alt+shift+cmd", with: "ctrl+alt+cmd+shift"), "\(name) comes back as it went in")
        }
        let c = Shortcut("ctrl+alt+space")!
        check(c.carbonModifiers == UInt32(0x1000 | 0x0800), "Carbon's control and option")
        check(c.menuKey == " " && c.menuMask == (1 << 18 | 1 << 19), "the menu item shows it")
        check(Shortcut("cmd+shift+f2")?.menuKey == "\u{F705}" && Shortcut("cmd+left")?.menuKey == "\u{F702}", "function and arrow keys in a menu")
    }

    // MARK: place, pull and sound level

    /// A display of 1440 by 900 at the origin with a menu bar of 24, a notched one next to it on the left (negative coordinates),
    /// and a tall one above with a Dock on each side.
    private static let plain = BarScreen(frame: CGRect(x: 0, y: 0, width: 1440, height: 900), visible: CGRect(x: 0, y: 0, width: 1440, height: 876), topInset: 0)
    private static let notched = BarScreen(frame: CGRect(x: -1512, y: -40, width: 1512, height: 982), visible: CGRect(x: -1512, y: -40, width: 1512, height: 944), topInset: 38)
    private static let docked = BarScreen(frame: CGRect(x: 100, y: 900, width: 1000, height: 800), visible: CGRect(x: 180, y: 900, width: 880, height: 776), topInset: 0)

    static func theThreePlaces() {
        let w: CGFloat = 520
        check(BarPlace.x(.center, width: w, on: plain) == 460 && BarPlace.x(.left, width: w, on: plain) == 12 && BarPlace.x(.right, width: w, on: plain) == 908, "three places on the main display")
        check(BarPlace.x(.center, width: w, on: notched) == -1016 && BarPlace.x(.left, width: w, on: notched) == -1500 && BarPlace.x(.right, width: w, on: notched) == -532, "a display left of the main one has negative edges: \(BarPlace.x(.left, width: w, on: notched))")
        check(BarPlace.x(.left, width: w, on: docked) == 192 && BarPlace.x(.right, width: w, on: docked) == 528 && BarPlace.x(.center, width: w, on: docked) == 340, "the side places keep clear of a Dock on either side")
        let small = BarScreen(frame: CGRect(x: 0, y: 0, width: 400, height: 300), visible: CGRect(x: 0, y: 0, width: 400, height: 276), topInset: 0)
        check(BarAnchor.allCases.allSatisfy { BarPlace.x($0, width: w, on: small) == 0 }, "a display narrower than the bar: all three are its left edge")
        check(BarPlace.clamp(x: 5000, width: w, on: plain) == 920 && BarPlace.clamp(x: -5000, width: w, on: plain) == 0 && BarPlace.clamp(x: 300, width: w, on: plain) == 300, "the bar never leaves what is visible")
        check(plain.top == 870 && notched.top == 898 && docked.top == 1670, "under the menu bar, or under the notch: \(notched.top)")
        for a in BarAnchor.allCases {
            let x = BarPlace.x(a, width: w, on: notched)
            check(BarPlace.nearest(midX: x + w / 2, width: w, on: notched) == a, "\(a) is nearest to itself")
        }
        check(BarPlace.nearest(midX: 700, width: w, on: plain) == .center && BarPlace.nearest(midX: 500, width: w, on: plain) == .center, "near the middle: centre")
        check(BarPlace.nearest(midX: 273, width: w, on: plain) == .left && BarPlace.nearest(midX: 1200, width: w, on: plain) == .right, "near an edge: that edge")
        check(BarPlace.nearest(midX: 496, width: w, on: plain) == .center && BarPlace.nearest(midX: 495, width: w, on: plain) == .left, "halfway between 272 and 720 is the centre, a point short of it the edge")
        let suite = "robin.test.place.\(UUID().uuidString)"
        let d = UserDefaults(suiteName: suite)!
        defer { d.removePersistentDomain(forName: suite) }
        check(BarPlace.stored(d) == .center, "nothing kept: centre")
        for a in BarAnchor.allCases { BarPlace.store(a, in: d); check(BarPlace.stored(d) == a, "\(a) is kept") }
        d.set("middle", forKey: BarPlace.key)
        check(BarPlace.stored(d) == .center, "a word nobody knows: centre")
        d.set(3, forKey: BarPlace.key)
        check(BarPlace.stored(d) == .center, "a number: centre")
        let frames = [plain.frame, notched.frame, docked.frame]
        check(BarPlace.screen(at: CGPoint(x: -10, y: 100), in: frames) == 1 && BarPlace.screen(at: CGPoint(x: 10, y: 100), in: frames) == 0 && BarPlace.screen(at: CGPoint(x: 500, y: 1000), in: frames) == 2, "the display that has the pointer, by its coordinates")
        check(BarPlace.screen(at: CGPoint(x: 10, y: 900), in: frames) == 0 && BarPlace.screen(at: CGPoint(x: 10, y: 0), in: frames) == nil, "the pointer on the top edge is in that display, on the bottom edge it is not")
        check(BarPlace.screen(at: CGPoint(x: 1440, y: 100), in: frames) == nil && BarPlace.screen(at: CGPoint(x: 0, y: 100), in: frames) == 0, "right edge out, left edge in")
        check(BarPlace.screen(at: CGPoint(x: 5000, y: 5000), in: frames) == nil && BarPlace.screen(at: .zero, in: []) == nil, "in no display")
    }

    static func pullingTheGlass() {
        let w: CGFloat = 520
        var d = BarDrag(mouseX: 700, left: 460)
        check(d.move(to: 702, width: w, on: plain) == nil && !d.moved, "two points is a click")
        check(d.move(to: 704, width: w, on: plain) == 464 && d.moved, "four points is a pull")
        check(d.move(to: 701, width: w, on: plain) == 461, "and once it is one, it follows the pointer back")
        check(d.move(to: 5000, width: w, on: plain) == 920 && d.move(to: -5000, width: w, on: plain) == 0, "it follows the pointer only as far as the display")
        var back = BarDrag(mouseX: 700, left: 460)
        check(back.move(to: 696, width: w, on: plain) == 456 && back.move(to: 697, width: w, on: plain) == 457, "to the left")
        var click = BarDrag(mouseX: 700, left: 460)
        for x in [701, 699, 702, 698, 700] { check(click.move(to: CGFloat(x), width: w, on: plain) == nil, "a shaky click is not a pull") }
        check(!click.moved, "and does not become one")
    }

    static func theDotFollowsTheSound() {
        check(MicDot.scale(level: 0, reduceMotion: false) == 1 && MicDot.scale(level: 1, reduceMotion: false) == 1.75, "from its own size to three quarters more")
        check(MicDot.scale(level: 0.5, reduceMotion: false) == 1.375, "half")
        check(MicDot.scale(level: 2, reduceMotion: false) == 1.75 && MicDot.scale(level: -1, reduceMotion: false) == 1, "a level out of range is held to it")
        check(MicDot.scale(level: .nan, reduceMotion: false) == 1 && MicDot.scale(level: .infinity, reduceMotion: false) == 1, "no number, no change")
        check([0, 0.25, 0.5, 1].allSatisfy { MicDot.scale(level: $0, reduceMotion: true) == 1 }, "with Reduce Motion nothing grows")
        var last: CGFloat = 0
        for i in 0...20 {
            let s = MicDot.scale(level: Float(i) / 20, reduceMotion: false)
            check(s >= last, "a louder sound is never a smaller dot")
            last = s
        }
    }

    static func whoLooksAtTheLevel() {
        let feed = LevelFeed()
        var told: [Bool] = [], a: [Float] = [], b: [Float] = []
        feed.measuring = { told.append($0) }
        feed.send(0.5)
        check(told.isEmpty && !feed.isMeasuring, "nobody looks: nothing is measured")
        feed.use("settings") { a.append($0) }
        check(told == [true] && feed.isMeasuring, "the first one starts it")
        feed.use("bar") { b.append($0) }
        feed.use("bar") { b.append($0 + 1) }
        check(told == [true], "a second one, or the same one again, changes nothing")
        feed.send(0.25)
        check(a == [0.25] && b == [1.25], "each gets the level, a user once: \(a) \(b)")
        feed.use("settings", nil)
        feed.send(0.75)
        check(told == [true] && a == [0.25] && b == [1.25, 1.75], "one leaves, the other still hears")
        feed.use("settings", nil)
        check(told == [true], "leaving twice is leaving once")
        feed.use("bar", nil)
        check(told == [true, false] && !feed.isMeasuring, "the last one stops it")
        feed.send(1)
        check(a.count == 1 && b.count == 2, "and nothing is heard after")
    }
}
