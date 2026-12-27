import AppKit
import ApplicationServices
import Carbon.HIToolbox

struct HErr: Error { let msg: String; init(_ m: String) { msg = m } }

/// Result of one `act`. `data` goes to the model and never to the log.
struct HOutcome: @unchecked Sendable {
    var ok: Bool
    var error: String?
    var data: Any?
    /// `act` kind `undo` can take this action back.
    var undo = false
    /// What was in front right after it. nil: not looked at, or not known in time.
    var after: After?
    /// On failure: the characters that were typed, or the keys of a list that were pressed.
    var typed: Int?

    /// `act_result`.
    func message(_ id: String) -> [String: Any] {
        var r: [String: Any] = ["type": "act_result", "id": id, "ok": ok, "t_done": nowMs()]
        if let error { r["error"] = error }
        if let data { r["data"] = data }
        if undo { r["undo"] = true }
        if let after { r["after"] = after.json }
        if let typed { r["typed"] = typed }
        if !JSONSerialization.isValidJSONObject(r) { r["data"] = nil; r["ok"] = false; r["error"] = "unserialisable data" }
        return r
    }
}

/// The app took the action but did not say so in time. robind counts it as unknown and never repeats it blindly.
let appSilent = "the app did not answer: it may have worked"

/// As `appSilent`, for a text that stopped half way: the whole of it again would double the part that is there.
let appHasPart = "the app did not answer: it may have part of the text"

let ownInFront = "Robin's own settings are in front"

/// robind ends the task on it (`IGNORED` in hands.rs).
let ignoredApp = "ignored app"
/// What an older robind (one that sends no `expect`) is told for `wrong_app`.
let otherInFront = "another app is in front"

/// The task no longer waits for an act (Stop, or it took too long): what has not happened yet does not happen. Also read off
/// the main actor, by what waits there (a permission prompt, a script in a queue, the next file).
final class ActStop: @unchecked Sendable {
    static let error = "stopped"
    private let lock = NSLock()
    private var on = false
    func set() { lock.lock(); on = true; lock.unlock() }
    var isSet: Bool { lock.lock(); defer { lock.unlock() }; return on }
}

/// One `act` while it runs.
@MainActor
final class RunningAct {
    let id: String
    let expect: Expect?
    var task: String?
    var step = 0
    /// The app that gets the keys: the one robind judged, or the one in front when the action began.
    var pid: pid_t?
    /// Clicks and keys of the user before it began.
    private let touches = UserTouch.count
    /// Characters typed so far, in Unicode scalars, as robind counts them. For a list of keys: how many were pressed.
    var typed = 0
    /// When it stops waiting and typing, on the clock of `Hands`. robind gives up on an action after 10 s and looks again.
    var end = Double.infinity
    /// The app said at least once what has the keyboard: when it does not say it now, it is busy.
    var saw = false
    /// `expect` was compared already, before the first event.
    var compared = false
    /// What had the keyboard when Tab, an arrow or Esc was pressed. nil: nothing was pressed that moves it.
    var left: Keyboard?
    /// The robind that asked is gone: nobody waits for the answer.
    var dropped = false
    /// When the windows were last looked through for a macOS alert.
    var alertAt = -Double.infinity

    init(_ id: String = "", _ expect: Expect? = nil, pid: pid_t? = nil, stop: ActStop = ActStop()) {
        self.id = id
        self.expect = expect
        self.pid = expect?.pid.map(pid_t.init) ?? pid
        self.stop = stop
    }

    /// What `act_cancel` sets, for the parts of the action that wait outside the main actor.
    let stop: ActStop
    /// `act_cancel` came.
    var cancelled: Bool {
        get { stop.isSet }
        set { if newValue { stop.set() } }
    }
    var stopped: Bool { cancelled || UserTouch.count != touches }

    /// An error as this robind reads it: one that sends no `expect` knows only the older phrases.
    func error(_ code: String, old: String? = nil) -> HErr { HErr(expect == nil ? old ?? code : code) }

    /// The app does not say, or not in time, where more text would go.
    var stuck: HErr { error("changed", old: typed > 0 ? appHasPart : "app did not respond") }
}

/// What has the keyboard at one moment. The text of a password field is not read.
struct Keyboard { var field: AXUIElement?, role: String?, text: String? }

struct KeyCombo {
    let code: CGKeyCode
    let flags: CGEventFlags
    let printable: Bool
    /// Cmd-V, with any other modifier.
    var pastes = false

    /// It puts text where the keyboard is.
    var writes: Bool { pastes || printable && flags.intersection([.maskCommand, .maskControl]).isEmpty }
    /// Tab, an arrow or Esc: another control can have the keyboard after it.
    var movesFocus: Bool { [48, 53, 123, 124, 125, 126].contains(code) }
}

/// Where each character is on a keyboard layout: "a" is another key on a French keyboard than on a US one, and Cmd with
/// the US position of "a" would be Cmd-Q there.
struct KeyLayout {
    private var plain: [Character: CGKeyCode] = [:]
    private var shifted: [Character: CGKeyCode] = [:]
    /// With Cmd down some layouts switch (Dvorak - QWERTY \u{2318}, Cyrillic to Latin).
    private var command: [Character: CGKeyCode] = [:]

    /// `data`: the layout's `kTISPropertyUnicodeKeyLayoutData`. Empty without it: the US positions are used.
    init(_ data: Data?) {
        guard let data else { return }
        data.withUnsafeBytes { raw in
            guard let p = raw.baseAddress?.assumingMemoryBound(to: UCKeyboardLayout.self) else { return }
            func char(_ code: UInt16, _ mods: Int) -> Character? {
                var dead: UInt32 = 0, n = 0
                var buf = [UniChar](repeating: 0, count: 4)
                let r = UCKeyTranslate(p, code, UInt16(kUCKeyActionDown), UInt32(mods >> 8) & 0xFF, UInt32(LMGetKbdType()),
                                       OptionBits(kUCKeyTranslateNoDeadKeysMask), &dead, 4, &n, &buf)
                let s = String(utf16CodeUnits: buf, count: n).lowercased()
                return r == noErr && s.count == 1 ? s.first : nil
            }
            // The character keys of the main block (above them: the keypad, arrows and function keys).
            for code in UInt16(0)...50 {
                if let c = char(code, 0), plain[c] == nil { plain[c] = code }
                if let c = char(code, shiftKey), shifted[c] == nil { shifted[c] = code }
                if let c = char(code, cmdKey), command[c] == nil { command[c] = code }
            }
        }
    }

    /// The key for `c`, and whether it needs Shift. Cmd-1 is the key marked 1 without Shift, also on a French keyboard.
    func key(_ c: Character, cmd: Bool) -> (CGKeyCode, shift: Bool)? {
        if cmd, let k = command[c] { return (k, false) }
        if let k = plain[c] { return (k, false) }
        return shifted[c].map { ($0, !cmd || !c.isNumber) }
    }

    @MainActor private static var cached: (id: String, layout: KeyLayout)?

    /// The layout in use now.
    @MainActor static func current() -> KeyLayout {
        guard let src = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue() else { return KeyLayout(nil) }
        let id = TISGetInputSourceProperty(src, kTISPropertyInputSourceID).map { Unmanaged<CFString>.fromOpaque($0).takeUnretainedValue() as String } ?? ""
        if let c = cached, c.id == id, !id.isEmpty { return c.layout }
        let l = KeyLayout(KeyLayout.data(src))
        cached = (id, l)
        return l
    }

    static func data(_ src: TISInputSource) -> Data? {
        TISGetInputSourceProperty(src, kTISPropertyUnicodeKeyLayoutData).map { Unmanaged<CFData>.fromOpaque($0).takeUnretainedValue() as Data }
    }
}

enum KeyParser {
    private static let named: [String: Int] = [
        "return": 36, "enter": 36, "tab": 48, "space": 49, "delete": 51, "backspace": 51, "esc": 53, "escape": 53,
        "forwarddelete": 117, "del": 117, "left": 123, "right": 124, "down": 125, "up": 126, "home": 115, "end": 119,
        "pageup": 116, "pgup": 116, "pagedown": 121, "pgdn": 121,
    ]
    /// US positions, for a character the layout does not have.
    private static let chars: [Character: Int] = [
        "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13,
        "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25,
        "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "l": 37, "j": 38,
        "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
    ]
    private static let fkeys: [Int] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90]

    static let modifiers: [String: CGEventFlags] = [
        "cmd": .maskCommand, "command": .maskCommand, "meta": .maskCommand, "shift": .maskShift, "alt": .maskAlternate, "option": .maskAlternate,
        "opt": .maskAlternate, "ctrl": .maskControl, "control": .maskControl, "fn": .maskSecondaryFn,
    ]

    static func parse(_ s: String, _ layout: KeyLayout) -> KeyCombo? {
        let parts = s.lowercased().split(separator: "+", omittingEmptySubsequences: false)
            .map { $0.trimmingCharacters(in: .whitespaces) }
        guard let key = parts.last, !key.isEmpty else { return nil }
        var flags: CGEventFlags = []
        for m in parts.dropLast() {
            guard let f = modifiers[m] else { return nil }
            flags.insert(f)
        }
        let pastes = key == "v" && flags.contains(.maskCommand)
        if let c = named[key] {
            let nav: Set<String> = ["forwarddelete", "del", "left", "right", "down", "up", "home", "end", "pageup", "pgup", "pagedown", "pgdn"]
            if nav.contains(key) { flags.insert(.maskSecondaryFn) }
            return KeyCombo(code: CGKeyCode(c), flags: flags, printable: key == "space")
        }
        if key.hasPrefix("f"), let n = Int(key.dropFirst()), n >= 1, n <= fkeys.count {
            flags.insert(.maskSecondaryFn)
            return KeyCombo(code: CGKeyCode(fkeys[n - 1]), flags: flags, printable: false)
        }
        if key.count == 1, let ch = key.first, let (c, shift) = layout.key(ch, cmd: flags.contains(.maskCommand)) {
            if shift { flags.insert(.maskShift) }
            return KeyCombo(code: c, flags: flags, printable: true, pastes: pastes)
        }
        if key.count == 1, let ch = key.first, let c = chars[ch] { return KeyCombo(code: CGKeyCode(c), flags: flags, printable: true, pastes: pastes) }
        return nil
    }
}

/// Executes `act{id, task, step, action}` and answers `act_result`. Events it posts carry `robinEventMarker`.
@MainActor
final class Hands {
    private let daemon: Daemon
    let actions: Actions
    private let store = ElementStore.shared
    private let source: CGEventSource?
    /// The process of the app in front.
    var frontPid: () -> pid_t? = { NSWorkspace.shared.frontmostApplication?.processIdentifier }
    var frontApp: () -> String? = { NSWorkspace.shared.frontmostApplication?.bundleIdentifier }
    /// The accessibility calls, the windows on the screen, and whether macOS keeps what is typed to one app now.
    var ax: any AXAccess = MacAX()
    /// For what is read after an action, which may take 15 ms.
    var quickAX: any AXAccess = MacAX(wait: 0.015)
    var windows: () -> [ScreenWindow] = { ScreenWindow.all() }
    var displays: () -> [CGRect] = { ScreenWindow.displays() }
    var secureInput: () -> Bool = { IsSecureEventInputEnabled() }
    var trusted: () -> Bool = { AXIsProcessTrusted() }
    /// The names of the app whose window is at a point, nil for the app in front.
    var owner: @MainActor (CGPoint?) -> [String] = Hands.names(at:)
    /// The names of the app that would open a page or a file.
    var browser: (URL) -> [String] = { NSWorkspace.shared.urlForApplication(toOpen: $0).map { AppNames(at: $0).all } ?? [] }
    /// Tests bring an answer of their own for these three. Without one the accessibility calls above are asked: the element
    /// at a point, the label an element has now, and whether it has the keyboard focus.
    var hit: (@MainActor (CGPoint) -> AXUIElement?)?
    var label: ((AXUIElement) -> String?)?
    var focused: ((AXUIElement) -> Bool)?
    /// Milliseconds on a clock that only goes forward.
    var clock: () -> Double = { ProcessInfo.processInfo.systemUptime * 1000 }
    /// Waits this many milliseconds.
    var pause: (Double) async -> Void = { try? await Task.sleep(nanoseconds: UInt64($0 * 1_000_000)) }
    private var running: [String: RunningAct] = [:]
    /// Sends `act_result`.
    lazy var answer: ([String: Any]) -> Void = { [daemon] in daemon.send($0) }
    /// Sends one key or mouse event to the Mac.
    var post: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    /// `pointer_speed`: how the pointer goes to a click.
    enum PointerSpeed: String {
        case instant, fast, balanced, slow
        var ms: Double { switch self { case .instant: 0; case .fast: 70; case .balanced: 180; case .slow: 450 } }
    }
    var pointerSpeed = PointerSpeed.instant
    /// Shows where Robin clicked.
    var ring: (CGPoint) -> Void = { ClickRing.show(at: $0) }
    /// Texts from before Robin changed them, in memory only and only for the running task.
    private var before: (task: String?, texts: [TextBefore]) = (nil, [])
    private struct TextBefore {
        let step: Int
        let field: AXUIElement
        let old: String
        let new: String
        /// `new` took the place of all of `old`, or was typed somewhere in it.
        let all: Bool
    }

    init(daemon: Daemon, actions: Actions) {
        self.daemon = daemon
        self.actions = actions
        source = CGEventSource(stateID: .privateState)
        source?.userData = robinEventMarker
    }

    func handle(_ m: [String: Any]) {
        guard let id = m["id"] as? String else { return }
        var a = m["action"] as? [String: Any] ?? [:]
        if let s = m["snapshot"] as? String { a["snapshot"] = s } // robind sends it beside the action
        a["task"] = m["task"]
        let kind = a["kind"] as? String ?? ""
        let exclude = m["exclude"] as? [String] ?? []
        let act = RunningAct(id, (m["expect"] as? [String: Any]).map(Expect.init), pid: frontPid())
        act.task = m["task"] as? String
        act.step = m["step"] as? Int ?? 0
        act.end = clock() + 8000
        if before.task != act.task { before = (act.task, []) }
        let t0 = nowMs()
        running[id] = act
        Task { @MainActor in
            var out: HOutcome
            do { out = try await self.perform(kind, a, act, exclude) }
            catch let e as HErr { out = HOutcome(ok: false, error: e.msg) }
            catch { out = HOutcome(ok: false, error: "failed") }
            if !out.ok && act.typed > 0 { out.typed = act.typed }
            // An older robind, which sends no `expect`, does not read it.
            if act.expect != nil {
                // A cancellation before the first event and one mid-step have the same result on this protocol.
                if out.error == ActStop.error { out.error = "interrupted" }
                let arrived = await self.focusMoved(act)
                if !act.dropped { out.after = self.inFrontNow(act.task, snapshot: a["snapshot"] as? String, focus: arrived) }
            }
            if self.running[id] === act { self.running[id] = nil }
            if act.dropped { return }
            let r = out.message(id)
            log("act \(id) kind=\(kind) ok=\(r["ok"] as? Bool ?? false) ms=\(Int(nowMs() - t0))")
            self.answer(r)
        }
    }

    /// `act_cancel`: an action that takes time stops half way and answers `interrupted`. Any other runs to its end.
    func cancel(_ id: String) {
        log("act_cancel \(id)")
        running[id]?.cancelled = true
    }

    /// The connection to robind is gone, and with it the only one that could stop an action. The next robind may use the
    /// same ids and task names: it gets no answer, no element and no `undo` from before.
    func daemonGone() {
        for act in running.values { (act.cancelled, act.dropped) = (true, true) }
        running = [:]
        before = (nil, [])
        store.forget()
    }

    /// The action presses Esc: robind stops a task or lesson when the user does, so that one must not count.
    static func pressesEsc(_ action: [String: Any]?) -> Bool {
        let keys = (action?["keys"] as? [String]) ?? (action?["keys"] as? String).map { [$0] } ?? []
        return keys.contains { ["esc", "escape"].contains($0.lowercased()) }
    }

    // MARK: dispatch

    /// `exclude`: the apps on the user's ignore list. Nothing goes to them.
    private func perform(_ kind: String, _ a: [String: Any], _ act: RunningAct, _ exclude: [String]) async throws -> HOutcome {
        // The stop came while the app was busy. What follows, up to the first event, runs in one go: no later stop fits in.
        if act.cancelled { throw HErr(ActStop.error) }
        switch kind {
        case "wait":
            // A click of the user does not end it: robind decides whether the task goes on.
            var left = min(15_000, max(0, (a["ms"] as? Double) ?? 0))
            while left > 0 && !act.cancelled {
                await pause(min(left, 50))
                left -= 50
            }
            if act.cancelled { throw HErr("interrupted") }
            return HOutcome(ok: true)
        case "open_app":
            guard let path = (a["path"] as? String) ?? (a["name"] as? String).flatMap(Hands.appPath) else { throw HErr("app not found") }
            return await withCheckedContinuation { c in
                actions.openApp(path: path) { ok, err in c.resume(returning: HOutcome(ok: ok, error: err)) }
            }
        case "open_url":
            if !exclude.isEmpty, let u = (a["url"] as? String).flatMap(URL.init(string:)), ScreenLook.ignored(browser(u), exclude) { throw HErr(ignoredApp) }
            try actions.opener.link(a["url"] as? String ?? "", asked: a["asked"] as? Bool ?? false)
            return HOutcome(ok: true)
        case "open_path":
            // The app that takes the file may be on the list as well.
            if !exclude.isEmpty, let path = a["path"] as? String, ScreenLook.ignored(browser(URL(fileURLWithPath: (path as NSString).expandingTildeInPath)), exclude) { throw HErr(ignoredApp) }
            try actions.opener.path(a["path"] as? String ?? "", asked: a["asked"] as? Bool ?? false)
            return HOutcome(ok: true)
        case "skill":
            guard let name = a["name"] as? String else { throw HErr("missing name") }
            if name == "mail.accounts" || name.hasPrefix("mail.dot_") {
                guard act.task == "dot", act.id.hasPrefix("dot") else { throw HErr("wrong_task") }
                if ScreenLook.ignored(["Mail", "com.apple.mail"], exclude) { throw HErr(ignoredApp) }
            }
            let args = a["args"] as? [String: Any] ?? [:]
            return await withCheckedContinuation { c in
                Skills.run(name, args, act.stop) { ok, err, data in c.resume(returning: HOutcome(ok: ok, error: err, data: data)) }
            }
        default: break
        }
        let points = try refuseOwn(kind, a)
        if !exclude.isEmpty, (points.isEmpty ? [owner(nil)] : points.map { owner($0) }).contains(where: { ScreenLook.ignored($0, exclude) }) { throw HErr(ignoredApp) }
        guard trusted() else { throw HErr("accessibility not allowed") }
        // An older robind has no `expect.pid`: what goes to the app in front is for the one it saw there.
        let task = a["task"] as? String
        if act.expect == nil, ["type", "key", "click", "set_value"].contains(kind), a["snapshot"] as? String == store.snapshot(task: task),
           let pid = store.pid(task: task), let front = frontPid(), front != pid {
            throw HErr(otherInFront)
        }
        switch kind {
        case "press":
            let e = try entry(a)
            try await inFront(act)
            _ = try await place(e, act, pointer: false, labelled: true)
            try mayGoOn(act, keys: false)
            try await guardPaste(e.el, act)
            try mayGoOn(act, keys: false)
            let r = ax.press(e.el)
            guard r == .success else { throw refused(r, act) }
        case "focus":
            let e = try entry(a)
            try await inFront(act)
            try asJudged(act, e.el)
            try mayGoOn(act, keys: false)
            try focus(e, act)
        case "set_value":
            return HOutcome(ok: true, undo: try await setValue(a, act))
        case "type":
            guard let text = a["text"] as? String else { throw HErr("missing text") }
            try await inFront(act)
            try focusStays(a, act)
            // Once a text went to several fields there is no telling what was typed where.
            let field = text.contains("\t") ? nil : ax.focused(frontPid()), old = field.flatMap(plainText)
            try await typeText(text, act)
            guard let field, let old else { return HOutcome(ok: true) }
            return HOutcome(ok: true, undo: keep(TextBefore(step: act.step, field: field, old: old, new: text, all: false), act))
        case "undo":
            try await undo(a["step"] as? Int ?? -1, act)
        case "menu":
            try await menu(a["path"] as? [String] ?? [], act)
        case "key":
            let names = (a["keys"] as? [String]) ?? (a["keys"] as? String).map { [$0] } ?? [], layout = KeyLayout.current()
            // All of them first: half a list is worse than none.
            let combos = names.compactMap { KeyParser.parse($0, layout) }
            guard !names.isEmpty, combos.count == names.count, names.count <= 50 else { throw HErr("unknown key") }
            try await inFront(act)
            try focusStays(a, act)
            try mayGoOn(act, keys: true)
            try asJudged(act, nil)
            try await press(combos, names, act)
        case "click":
            try await click(a, act)
        case "scroll":
            try await scroll(a, act)
        case "move":
            let p = try await point(a, act)
            try await glide(to: p, act)
            try mayGoOn(act, keys: false)
            mouse(.mouseMoved, p)
        case "drag":
            try await drag(a, act)
        default:
            throw HErr("unknown kind")
        }
        return HOutcome(ok: true)
    }

    /// Robin must not change its own settings or answer its own cards. Gives the points on the screen where the action lands:
    /// none for what goes to the app in front.
    @discardableResult
    private func refuseOwn(_ kind: String, _ a: [String: Any]) throws -> [CGPoint] {
        guard ["type", "key", "click", "scroll", "press", "focus", "set_value", "move", "drag", "menu", "undo"].contains(kind) else { return [] }
        var own = frontPid() == getpid()
        // A panel of Robin's can have the keyboard while another app is in front (a lesson's answer field).
        if ["type", "key", "undo"].contains(kind) { own = own || NSApp?.keyWindow != nil }
        // The pointer reaches the window at a point, whatever app is in front.
        let pointer = ["click", "scroll", "move", "drag"].contains(kind) || kind == "set_value" && a["el"] == nil
        // The X on a drawing is for the user.
        if pointer { Ink.live?.hideClose() }
        var points: [CGPoint] = []
        for place in kind == "drag" ? ["from", "to"].map({ end(a, $0) }) : [a] {
            let target = try? entry(place)
            if let target { own = own || ax.pid(target.el) == getpid() }
            if pointer, let p = target.flatMap({ spot($0, ax.node($0.el)?.frame ?? $0.frame, given(place)) }) ?? given(place) ?? (kind == "scroll" ? self.pointer() : nil) {
                own = own || ownsPoint(p)
                points.append(p)
            }
        }
        if own { throw HErr(ownInFront) }
        return points
    }

    /// Replaced by the tests, whose points are on no real screen.
    var ownsPoint: @MainActor (CGPoint) -> Bool = { Hands.isOwn(at: $0) }

    /// A click there would land in a window of Robin's. The ink and the mark let clicks through and do not count.
    private static func isOwn(at p: CGPoint) -> Bool { NSApp?.window(withWindowNumber: window(at: p)) != nil }

    private static func window(at p: CGPoint) -> Int {
        NSWindow.windowNumber(at: Coords.toAppKit(CGRect(origin: p, size: .zero)).origin, belowWindowWithWindowNumber: 0)
    }

    private static func names(at p: CGPoint?) -> [String] {
        guard let p else { return NSWorkspace.shared.frontmostApplication.map { AppNames($0).all } ?? [] }
        let n = window(at: p)
        guard n > 0, let w = (CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(n)) as? [[String: Any]])?.first else { return [] }
        let app = (w[kCGWindowOwnerPID as String] as? pid_t).flatMap(NSRunningApplication.init(processIdentifier:))
        return [w[kCGWindowOwnerName as String] as? String ?? ""] + (app.map { AppNames($0).all } ?? [])
    }

    // MARK: before each event

    /// Looks again every `step` ms until `done`. False: it was not within `ms` by the clock, or the action has no time
    /// left. The question that an app is answering then is the last one. `later`: the first look comes after a pause.
    private func until(_ ms: Double, every step: Double = 20, later: Bool = false, _ act: RunningAct, _ done: () throws -> Bool) async throws -> Bool {
        let end = min(clock() + ms, act.end)
        if later { await pause(step) }
        while true {
            if act.stopped { throw HErr("interrupted") }
            if try done() { return true }
            if clock() >= end { return false }
            await pause(step)
        }
    }

    /// An app that was just opened takes a moment to come to the front.
    private func inFront(_ act: RunningAct) async throws {
        guard act.expect?.pid != nil else { return }
        _ = try await until(500, act) { frontPid() == act.pid }
    }

    /// Called before every event. Throws when the user took over, or when the event would go to another app than the one
    /// it was meant for.
    private func mayGoOn(_ act: RunningAct, keys: Bool) throws {
        if act.stopped { throw HErr("interrupted") }
        if keys { try refuseOwn("type", [:]) }
        if let pid = act.pid, frontPid() != pid { throw act.error("wrong_app", old: otherInFront) }
        // An alert of macOS has the keyboard without being the app in front.
        if keys, nowMs() - act.alertAt > 100 {
            act.alertAt = nowMs()
            if ScreenWindow.alert(windows()) { throw HErr("alert") }
        }
    }

    /// What robind judged is what is there now. Called right before the first event of an action. `target`: the element
    /// that the action is about. Fields that robind left empty are not compared.
    private func asJudged(_ act: RunningAct, _ target: AXUIElement?) throws {
        guard let e = act.expect else { return }
        if let w = e.window, ScreenWindow.front(of: act.pid, windows())?.id != w { throw HErr("changed") }
        if e.role != nil || e.label != nil, let target {
            guard let n = ax.node(target), same(n, e.role, e.label) else { throw HErr("changed") }
        }
        if let f = e.focus {
            guard let n = ax.focused(frontPid()).flatMap(ax.node), same(n, f.role, f.label) else { throw HErr("changed") }
        }
        if let d = e.defaultButton, defaultButton(ax).map({ sameWords($0, d) }) != true { throw HErr("changed") }
    }

    private func same(_ n: AXNode, _ role: String?, _ label: String?) -> Bool {
        (role ?? "").isEmpty || AXSnapshot.role(n) == role ? label.map { sameWords(AXSnapshot.label(n, ax), $0) } ?? true : false
    }

    /// The same words, or the same but for a running clock ("Pause, 0:42").
    private func sameWords(_ a: String, _ b: String) -> Bool {
        a.lowercased().split(whereSeparator: \.isWhitespace) == b.lowercased().split(whereSeparator: \.isWhitespace) || AXSnapshot.sameLabel(a, b)
    }

    /// The label of the button that Return presses in the front window.
    private func defaultButton(_ ax: any AXAccess) -> String? {
        frontPid().flatMap { ax.element(ax.app($0), kAXFocusedWindowAttribute) }.flatMap { ax.element($0, kAXDefaultButtonAttribute) }
            .flatMap(ax.node).map { AXSnapshot.label($0, ax) }
    }

    /// Where to use the element now. Throws when it is not the judged one (`judged`), and when it cannot be used: greyed
    /// out for 300 ms (`enabled`), scrolled away, or under something. `at`: a point on it, from the look.
    /// `labelled`: an older robind, which sends no `expect`, also gets the label that robind listed compared (`unchanged`).
    private func place(_ e: AXEntry, _ act: RunningAct, pointer: Bool, at: CGPoint? = nil, judged: Bool = true, enabled: Bool = true,
                       labelled: Bool = false) async throws -> CGPoint {
        guard var n = ax.node(e.el) else { throw act.error("changed", old: "element is gone") }
        if enabled, !n.enabled {
            _ = try await until(300, later: true, act) {
                n = ax.node(e.el) ?? n
                return n.enabled
            }
        }
        // After the wait: a button that wakes up can have another label.
        if judged { try asJudged(act, e.el) }
        if labelled, act.expect == nil { try unchanged(e, act, n) }
        guard n.enabled || !enabled else { throw HErr("disabled") }
        guard let p = spot(e, n.frame ?? e.frame, at) else { throw HErr("off_screen") }
        guard let hit = hitAt(p) else {
            if pointer { throw HErr("no element at point") }
            return p
        }
        // A press needs no pointer: Robin's own card over the button does not matter, and neither does an app that names
        // only a group at a point. A click goes to what is on top there.
        if !inside(hit, e.el), pointer || !(inside(e.el, hit) || ax.pid(hit) == getpid()) {
            throw act.error("covered", old: "a different element is at that point")
        }
        return p
    }

    /// The middle of the part of the element that can be seen, or the point `at` on it, which moves with it. nil: it
    /// cannot be seen there. `f`: the frame it has now.
    private func spot(_ e: AXEntry, _ f: CGRect, _ at: CGPoint?) -> CGPoint? {
        guard let seen = visible(e.el, f) else { return nil }
        guard let at else { return CGPoint(x: seen.midX, y: seen.midY) }
        let p = CGPoint(x: at.x + f.midX - e.frame.midX, y: at.y + f.midY - e.frame.midY)
        return seen.contains(p) ? p : nil
    }

    /// The part that is on a display and inside the lists and the window around it. A menu may be larger than its window.
    private func visible(_ el: AXUIElement, _ f: CGRect) -> CGRect? {
        var part = displays().map { $0.intersection(f) }.max { $0.width * $0.height < $1.width * $1.height } ?? .null, cur = el
        for _ in 0..<40 {
            guard let up = ax.element(cur, kAXParentAttribute), let n = ax.node(up), !["AXMenu", "AXPopover"].contains(n.role) else { break }
            if ["AXScrollArea", "AXWindow", "AXSheet"].contains(n.role), let around = n.frame { part = part.intersection(around) }
            if n.role == "AXWindow" { break }
            cur = up
        }
        return part.width > 0 && part.height > 0 ? part : nil
    }

    /// Tab, an arrow or Esc was pressed: waits up to 150 ms until something else has the keyboard and keeps it. False:
    /// nothing did, so what has it now may be about to lose it.
    private func focusMoved(_ act: RunningAct) async -> Bool {
        guard let left = act.left else { return true }
        var last: AXUIElement?
        let moved = try? await until(150, every: 10, later: true, act) {
            let now = quickAX.focused(frontPid()), before = last
            last = now
            guard let now, let before else { return false }
            return CFEqual(before, now) && left.field.map { !CFEqual($0, now) } ?? true
        }
        return moved ?? false
    }

    /// What is in front right after an action, for robind to compare with what it planned on. nil when the app does not
    /// say within 15 ms. `focus` false: where the keyboard goes is not known yet, so nothing is said of it.
    private func inFrontNow(_ task: String?, snapshot: String?, focus known: Bool) -> After? {
        let end = CFAbsoluteTimeGetCurrent() + 0.015, ax = quickAX
        guard let pid = frontPid() else { return nil }
        let app = ax.app(pid), win = ax.element(app, kAXFocusedWindowAttribute)
        var a = After(pid: Int(pid), app: NSRunningApplication(processIdentifier: pid)?.localizedName.map(plainName), window: ScreenWindow.front(of: pid, windows())?.id)
        a.title = win.flatMap { ax.string($0, kAXTitleAttribute) }.map { String($0.prefix(120)) }
        a.defaultButton = defaultButton(ax)
        let focus = ax.element(app, kAXFocusedUIElementAttribute)
        var unlisted: AXEntry?
        if known, let focus, let n = ax.node(focus) {
            let id = store.id(of: focus, task: task), role = AXSnapshot.role(n), label = AXSnapshot.label(n, ax, until: end)
            a.focus = .init(id: id, role: role, label: label, secure: n.secure, text: n.secure || AXSnapshot.textRoles.contains(n.role))
            if id == nil, !role.isEmpty {
                unlisted = AXEntry(el: focus, role: role, secure: n.secure, frame: n.frame ?? .zero, label: label)
            }
        }
        // The dialog around the keyboard, or a sheet that did not take it.
        var cur = focus ?? win
        for _ in 0..<40 {
            guard let el = cur, CFAbsoluteTimeGetCurrent() < end, let n = ax.node(el) else { break }
            if let l = AXSnapshot.layer(n) {
                a.layer = l
                if l != .menu { a.dialog = AXSnapshot.text(of: n, ax, until: end) }
                break
            }
            if n.role == "AXWindow" {
                if let sheet = n.children.lazy.compactMap(ax.node).first(where: { $0.role == "AXSheet" }) {
                    a.layer = .sheet
                    a.dialog = AXSnapshot.text(of: sheet, ax, until: end)
                }
                break
            }
            cur = ax.element(el, kAXParentAttribute)
        }
        guard CFAbsoluteTimeGetCurrent() < end else { return nil }
        store.updateFocus(unlisted, pid: pid, task: task, snapshot: snapshot)
        return a
    }

    // MARK: elements

    /// `key`: which of the action's elements. `el` is the one it is about.
    private func entry(_ a: [String: Any], _ key: String = "el") throws -> AXEntry {
        let task = a["task"] as? String
        if let s = a["snapshot"] as? String, s != store.snapshot(task: task) { throw HErr("stale snapshot") }
        guard let id = a[key] as? String else { throw HErr("unknown element") }
        let unlisted = key == "into" && id == AXWalk.focusId
        guard let e = unlisted ? store.unlistedFocus(task: task) : store.entry(id, task: task) else { throw HErr("unknown element") }
        return e
    }

    /// The element at a point.
    private func hitAt(_ p: CGPoint) -> AXUIElement? {
        if let hit { return hit(p) }
        return ax.at(p)
    }

    /// A button can acquire a label or change its label after robind checks it. Compare even an empty original label.
    private func unchanged(_ e: AXEntry, _ act: RunningAct, _ n: AXNode? = nil) throws {
        let now: String?
        if let label { now = label(e.el) } else { now = (n ?? ax.node(e.el)).map { AXSnapshot.label($0, ax) } }
        guard let now else { throw act.error("changed", old: "element is gone or its app did not respond") }
        guard AXSnapshot.sameLabel(now, e.label) else { throw act.error("changed", old: "the control changed") }
    }

    /// `into`: the control that had the keyboard when robind judged a key or a text. It goes nowhere else.
    private func focusStays(_ a: [String: Any], _ act: RunningAct) throws {
        guard a["into"] != nil else { return }
        let e = try entry(a, "into")
        if a["into"] as? String == AXWalk.focusId {
            guard let pid = store.pid(task: a["task"] as? String), frontPid() == pid,
                  let current = ax.focused(pid), CFEqual(current, e.el) else { throw act.error("changed", old: "another control has the focus") }
            guard let n = ax.node(current), AXSnapshot.role(n) == e.role, !n.secure else { throw act.error("changed", old: "the control changed") }
            try unchanged(e, act, n)
            return
        }
        try unchanged(e, act)
        guard focused?(e.el) ?? hasFocus(e.el) else { throw act.error("changed", old: "another control has the focus") }
    }

    private func focus(_ e: AXEntry, _ act: RunningAct) throws {
        let r = ax.set(e.el, kAXFocusedAttribute, kCFBooleanTrue)
        guard r == .success else { throw r == .invalidUIElement ? act.error("changed", old: "element is gone") : HErr(Hands.axMessage(r, press: false)) }
    }

    private func refused(_ r: AXError, _ act: RunningAct) -> HErr {
        switch r {
        case .invalidUIElement: act.error("changed", old: "element is gone")
        case .cannotComplete: act.error("unknown", old: appSilent)
        default: HErr(Hands.axMessage(r, press: true))
        }
    }

    private static func axMessage(_ r: AXError, press: Bool) -> String {
        switch r {
        case .invalidUIElement: return "element is gone"
        case .actionUnsupported: return "press not supported"
        case .cannotComplete: return press ? appSilent : "app did not respond"
        case .attributeUnsupported: return "not supported"
        default: return "ax error \(r.rawValue)"
        }
    }

    /// What has the keyboard, as the app says it now.
    private func look(_ act: RunningAct) -> KeyFocus {
        let f = ax.keyboard(frontPid())
        if case .at = f { act.saw = true }
        return f
    }

    /// The role of what has the keyboard, and whether it is for a password. A busy app gets up to 500 ms to say it, and
    /// then the action ends: nothing is typed without knowing. Only an app that never says it is taken at the word of
    /// macOS, which knows whether some password field is in use.
    private func receiver(_ act: RunningAct) async throws -> (role: String?, secure: Bool) {
        var found: (role: String?, secure: Bool)?
        _ = try await until(500, every: 10, act) {
            switch look(act) {
            // Not all of the field: this runs every 16 characters, and it can be a long text.
            case .at(let el): found = ax.kind(el).map { ($0.role, $0.secure) }
            case .nobody: found = act.saw ? nil : (nil, secureInput())
            case .silent: found = nil
            }
            return found != nil
        }
        guard var f = found else { throw act.stuck }
        // An open menu says nothing of the field under it.
        if ["AXMenu", "AXMenuItem"].contains(f.role) { f.secure = secureInput() }
        return f
    }

    /// Refuses to put text into a password field.
    private func guardSecureFocus(_ act: RunningAct) async throws {
        if try await receiver(act).secure { throw act.error("secure", old: "secure field") }
    }

    /// Called right before text is typed.
    private func mayType(_ act: RunningAct) async throws {
        try mayGoOn(act, keys: true)
        if clock() >= act.end { throw act.stuck }
        try await guardSecureFocus(act)
        // The app may have taken a while to answer.
        try mayGoOn(act, keys: true)
    }

    // MARK: paste

    /// Refuses to use `el` when that pastes into a password field: a menu item or a button, or something in one.
    private func guardPaste(_ el: AXUIElement, _ act: RunningAct) async throws {
        var cur = el
        for i in 0..<5 {
            guard let n = ax.node(cur) else {
                if i == 0 { throw act.error("changed", old: "element is gone") }
                return
            }
            if ["AXMenuItem", "AXButton", "AXMenuButton"].contains(n.role) {
                let title = AXSnapshot.label(n, ax)
                // The key and the name of the command are the same in every language.
                if title.lowercased().hasPrefix("paste") || pasteKey(cur) || ax.string(cur, kAXIdentifierAttribute)?.lowercased().hasPrefix("paste") ?? false {
                    try await guardSecureFocus(act)
                } else if n.role == "AXMenuItem", try await receiver(act).secure, menuBarPastes(title) {
                    throw act.error("secure", old: "secure field")
                }
                return
            }
            guard let up = ax.element(cur, kAXParentAttribute) else { return }
            cur = up
        }
    }

    private func pasteKey(_ item: AXUIElement) -> Bool { ax.string(item, kAXMenuItemCmdCharAttribute)?.lowercased() == "v" }

    /// A menu that opens at a field shows no keys. The menu bar has the same word with its key. True also when the bar
    /// cannot be read within 300 ms.
    private func menuBarPastes(_ title: String) -> Bool {
        let end = clock() + 300
        guard let bar = frontPid().flatMap({ ax.element(ax.app($0), kAXMenuBarAttribute) }).flatMap(ax.node) else { return true }
        for top in bar.children {
            for menu in clock() < end ? ax.node(top)?.children ?? [] : [] {
                for item in clock() < end ? ax.node(menu)?.children ?? [] : [] {
                    if clock() >= end { return true }
                    if pasteKey(item), ax.string(item, kAXTitleAttribute).map({ sameWords($0, title) }) ?? true { return true }
                }
            }
        }
        return clock() >= end
    }

    /// The item that Return chooses in a menu that is open over a password field, or that has the keyboard itself.
    private func chosenItem(_ act: RunningAct) -> AXUIElement? {
        guard let el = look(act).element, let k = ax.kind(el) else { return nil }
        if k.role == "AXMenuItem" { return el }
        let menu = k.role == "AXMenu" ? el : k.secure ? ax.node(el)?.children.first { ax.kind($0)?.role == "AXMenu" } : nil
        return menu.flatMap { ax.elements($0, kAXSelectedChildrenAttribute).first }
    }

    /// The keyboard is in `e`, or in something inside it.
    private func hasFocus(_ e: AXUIElement) -> Bool { ax.focused(frontPid()).map { inside($0, e) } ?? false }

    /// `el` is `outer`, or a part of it.
    private func inside(_ el: AXUIElement, _ outer: AXUIElement) -> Bool {
        var cur = el
        for _ in 0..<30 {
            if CFEqual(cur, outer) { return true }
            guard let up = ax.element(cur, kAXParentAttribute) else { return false }
            cur = up
        }
        return false
    }

    // MARK: set_value, type, key

    /// True: `undo` can take it back.
    private func setValue(_ a: [String: Any], _ act: RunningAct) async throws -> Bool {
        guard let text = a["text"] as? String else { throw HErr("missing text") }
        if a["el"] == nil { return try await setValue(at: a, text, act) }
        let e = try entry(a)
        guard let n = ax.node(e.el) else { throw act.error("changed", old: "element is gone") }
        if e.secure || n.secure { throw act.error("secure", old: "secure field") }
        guard AXSnapshot.textRoles.contains(e.role) else { throw HErr("not a text field") }
        try await inFront(act)
        try mayGoOn(act, keys: true)
        _ = try await place(e, act, pointer: false, labelled: true)
        act.compared = true
        try mayGoOn(act, keys: true)
        try focus(e, act)
        let old = plainText(e.el)
        if !put(text, into: e.el) { try await typeOver(e.el, text, act) }
        return old.map { keep(TextBefore(step: act.step, field: e.el, old: $0, new: text, all: true), act) } ?? false
    }

    /// For a field that is in no list: a click puts the keyboard there.
    private func setValue(at a: [String: Any], _ text: String, _ act: RunningAct) async throws -> Bool {
        try await click(a, act)
        act.compared = true
        guard let p = given(a) else { throw HErr("missing point") }
        func there() -> AXUIElement? { ax.focused(frontPid()).flatMap { ax.node($0)?.frame?.contains(p) ?? false ? $0 : nil } }
        var found: AXUIElement?
        _ = try await until(300, act) {
            found = there()
            return found != nil
        }
        guard let field = found, let n = ax.node(field) else { throw HErr("not a text field") }
        if n.secure { throw act.error("secure", old: "secure field") }
        guard AXSnapshot.textRoles.contains(n.role) else { throw HErr("not a text field") }
        let old = plainText(field)
        try await typeOver(field, text, act)
        return old.map { keep(TextBefore(step: act.step, field: field, old: $0, new: text, all: true), act) } ?? false
    }

    /// Sets a value without keys. False: it did not arrive, or a web page would not hear of it.
    private func put(_ text: String, into el: AXUIElement) -> Bool {
        !inWebPage(el) && ax.canSet(el, kAXValueAttribute) && ax.set(el, kAXValueAttribute, text as CFString) == .success
            && ax.string(el, kAXValueAttribute) == text
    }

    // MARK: undo

    /// The text of a field that is not secure.
    private func plainText(_ el: AXUIElement) -> String? {
        guard let n = ax.node(el), !n.secure, AXSnapshot.textRoles.contains(n.role), let v = n.value, v.utf16.count <= 100_000 else { return nil }
        return v
    }

    private func keep(_ t: TextBefore, _ act: RunningAct) -> Bool {
        guard act.task != nil, act.step > 0 else { return false }
        before.texts = before.texts.suffix(49) + [t]
        return true
    }

    /// Puts back the text from before. Only when the field shows what Robin left there: whatever came after it is the
    /// user's, or the app's.
    private func undo(_ step: Int, _ act: RunningAct) async throws {
        guard before.task == act.task, let i = before.texts.lastIndex(where: { $0.step == step }) else { throw HErr("cannot_undo") }
        let t = before.texts[i]
        guard let now = plainText(t.field), Hands.left(now, old: t.old, new: t.new, all: t.all) else { throw HErr("cannot_undo") }
        try await inFront(act)
        try mayGoOn(act, keys: true)
        try asJudged(act, nil)
        act.compared = true
        if !put(t.old, into: t.field) {
            guard ax.set(t.field, kAXFocusedAttribute, kCFBooleanTrue) == .success else { throw HErr("cannot_undo") }
            try await typeOver(t.field, t.old, act)
        }
        before.texts.remove(at: i)
    }

    /// `now` is what a field shows after `new` was typed into `old`, over a selection or not.
    nonisolated static func left(_ now: String, old: String, new: String, all: Bool) -> Bool {
        // Apps keep a line break in their own way.
        func lines(_ s: String) -> [Character] { s.map { $0.isNewline ? "\n" : $0 } }
        let now = lines(now), old = lines(old), new = lines(new)
        if all { return now == new }
        guard !new.isEmpty, now.count >= new.count else { return false }
        for i in 0...(now.count - new.count) where i <= old.count && now[i..<(i + new.count)].elementsEqual(new) {
            let rest = now[(i + new.count)...]
            if i + rest.count <= old.count, old.prefix(i).elementsEqual(now.prefix(i)), old.suffix(rest.count).elementsEqual(rest) { return true }
        }
        return false
    }

    // MARK: menu

    /// Chooses from the menu bar without opening a menu on the screen.
    private func menu(_ path: [String], _ act: RunningAct) async throws {
        guard path.count > 1 else { throw HErr("no_menu") }
        try await inFront(act)
        guard let pid = act.pid ?? frontPid(), let bar = ax.element(ax.app(pid), kAXMenuBarAttribute) else { throw HErr("no_menu") }
        func plain(_ s: String) -> String { s.replacingOccurrences(of: "…", with: "").trimmingCharacters(in: CharacterSet(charactersIn: ". \t\n")).lowercased() }
        var item: AXUIElement?, items = ax.node(bar)?.children ?? []
        // An app that stops answering in the middle is not asked for all the others.
        let end = clock() + 500
        for title in path {
            if let item { items = (ax.node(item)?.children ?? []).flatMap { clock() < end ? ax.node($0)?.children ?? [] : [] } }
            item = items.first { clock() < end && ax.string($0, kAXTitleAttribute).map(plain) == plain(title) }
            if item == nil, clock() >= end { throw act.stuck }
            if item == nil || plain(title).isEmpty { throw HErr("no_menu") }
        }
        guard let item, var n = ax.node(item), !n.children.contains(where: { ax.string($0, kAXRoleAttribute) == "AXMenu" }) else { throw HErr("no_menu") }
        if !n.enabled {
            _ = try await until(300, later: true, act) {
                n = ax.node(item) ?? n
                return n.enabled
            }
        }
        guard n.enabled else { throw HErr("disabled") }
        try asJudged(act, item)
        try mayGoOn(act, keys: false)
        try await guardPaste(item, act)
        try mayGoOn(act, keys: false)
        let r = ax.press(item)
        guard r == .success else { throw refused(r, act) }
    }

    /// Selects all in `field` and types over it. Waits up to 300 ms for the keyboard to be there: Cmd-A anywhere else
    /// would select, and the text replace, something the user never named.
    private func typeOver(_ field: AXUIElement, _ text: String, _ act: RunningAct) async throws {
        guard try await until(300, act, { hasFocus(field) }) else { throw act.error("changed", old: "the field did not take the keyboard") }
        try await mayType(act)
        guard let all = KeyParser.parse("cmd+a", .current()) else { throw HErr("unknown key") }
        postKey(all.code, all.flags)
        await pause(60)
        if text.isEmpty {
            try mayGoOn(act, keys: true)
            return postKey(51, [])
        }
        try await typeText(text, act)
    }

    private func inWebPage(_ el: AXUIElement) -> Bool {
        var cur = el
        for _ in 0..<40 {
            guard let up = ax.element(cur, kAXParentAttribute) else { return false }
            if ax.string(up, kAXRoleAttribute) == "AXWebArea" { return true }
            cur = up
        }
        return false
    }

    private func mark(_ ev: CGEvent) { ev.setIntegerValueField(.eventSourceUserData, value: robinEventMarker) }

    private func postKey(_ code: CGKeyCode, _ flags: CGEventFlags, unicode: String? = nil) {
        for down in [true, false] {
            guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { continue }
            ev.flags = flags
            if let u = unicode {
                var chars = Array(u.utf16)
                ev.keyboardSetUnicodeString(stringLength: chars.count, unicodeString: &chars)
            }
            mark(ev)
            post(ev)
        }
    }

    /// Return in a chat's text box sends: a line break there is Shift+Return. The local editors take a plain Return as
    /// a new line, and in a one-line field Return is what a line break means (a search).
    nonisolated static func lineBreak(role: String?, app: String?) -> CGEventFlags {
        if let role, ["AXTextField", "AXSearchField", "AXComboBox"].contains(role) { return [] }
        if let app, ["com.apple.Notes", "com.apple.TextEdit"].contains(app) { return [] }
        return .maskShift
    }

    /// Types in parts of 16 characters. Before each part it looks who has the keyboard, and it stops at the user's
    /// first click or key.
    func typeText(_ text: String, _ given: RunningAct? = nil) async throws {
        let act = given ?? RunningAct(pid: frontPid())
        do {
            try await inFront(act)
            try mayGoOn(act, keys: true)
            // A field that was set was compared before.
            if !act.compared { try asJudged(act, nil) }
            try await typeParts(text, act)
        } catch {
            throw act.expect == nil && act.typed > 0 ? HErr(appHasPart) : error
        }
    }

    /// For what has only a stop: the text ends at the first part after it is set.
    func typeText(_ text: String, _ stop: ActStop) async throws {
        try await typeText(text, RunningAct(pid: frontPid(), stop: stop))
    }

    private func typeParts(_ text: String, _ act: RunningAct) async throws {
        try await guardSecureFocus(act)
        /// `line`: what was typed since the last key that can move the keyboard. `start`: what had the keyboard before it.
        var chunk = "", line = "", start = Keyboard(), pressed: (at: Keyboard, tab: Bool)?
        if text.contains(where: { $0 == "\t" || $0.isNewline }) { start = keyboard(act) }
        func arrive() async throws {
            guard let p = pressed else { return }
            try await nextField(p.at, line, tab: p.tab, act)
            (pressed, line, act.left) = (nil, "", nil)
            start = keyboard(act)
        }
        func flush() async throws {
            guard !chunk.isEmpty else { return }
            try await arrive()
            try await mayType(act)
            postKey(0, [], unicode: chunk)
            act.typed += chunk.unicodeScalars.count
            line += chunk
            chunk = ""
            await pause(5)
        }
        for (i, ch) in zip(text.indices, text) {
            guard ch.isNewline || ch == "\t" else {
                chunk.append(ch)
                if chunk.utf16.count >= 16 { try await flush() }
                continue
            }
            try await flush()
            try await arrive()
            var flags: CGEventFlags = [], moves = true
            if ch != "\t" {
                let role = try await receiver(act).role
                flags = Hands.lineBreak(role: role, app: frontApp())
                // Shift-Return stays in its field, and so does Return in a text of many lines.
                moves = flags.isEmpty && role != kAXTextAreaRole
            }
            let more = text.index(after: i) < text.endIndex
            let now = moves && more ? try await caughtUp(line, start, act) : keyboard(act)
            try mayGoOn(act, keys: true)
            if moves { pressed = (now, ch == "\t") } else { line += "\n" }
            if ch == "\t" { act.left = now }
            postKey(ch == "\t" ? 48 : 36, flags)
            act.typed += ch.unicodeScalars.count
            await pause(5)
        }
        try await flush()
    }

    /// Presses a list of keys. `names`: as robind wrote them.
    private func press(_ combos: [KeyCombo], _ names: [String], _ act: RunningAct) async throws {
        /// As in `typeParts`. `line` nil: a key changed the text in a way that is not known here.
        var line: String? = "", start = Keyboard(), pressed: (at: Keyboard, tab: Bool)?
        /// Tab or Return, with a key behind it that writes.
        func moves(_ i: Int) -> Bool { [48, 36].contains(combos[i].code) && combos[(i + 1)...].contains(where: \.writes) }
        if combos.indices.contains(where: moves) { start = keyboard(act) }
        for (i, combo) in combos.enumerated() {
            if i > 0 { await pause(10) }
            // Each Tab has to arrive before the next key: two at once can be told from one only by where they end.
            if let p = pressed {
                try await nextField(p.at, line, tab: p.tab, act)
                (pressed, line, start) = (nil, "", keyboard(act))
            } else if i > 0, combos[i - 1].code == 48, combo.movesFocus { _ = await focusMoved(act) }
            if combo.writes { try await mayType(act) }
            if [36, 49].contains(combo.code), let item = chosenItem(act) { try await guardPaste(item, act) }
            var now = combo.movesFocus || moves(i) ? keyboard(act, text: false) : Keyboard()
            // Return in a text of many lines stays there.
            let stays = combo.code == 36 && now.role == kAXTextAreaRole
            if moves(i), !stays {
                now = try await caughtUp(line, start, act)
                pressed = (now, combo.code == 48)
            }
            try mayGoOn(act, keys: true)
            if combo.movesFocus { act.left = now }
            postKey(combo.code, combo.flags)
            act.typed += 1
            if pressed != nil { continue }
            let name = names[i].lowercased().split(separator: "+").last.map(String.init) ?? ""
            if stays { line?.append("\n") }
            else if combo.writes, !combo.pastes, !combo.flags.contains(.maskAlternate), name == "space" || name.count == 1 { line?.append(name == "space" ? " " : name) }
            // Arrows, Home, End, the Page keys and Esc change no text.
            else if line != "" || !(combo.movesFocus || [115, 116, 119, 121].contains(combo.code)) { line = nil }
        }
    }

    /// What has the keyboard now. The text of a password field is not read.
    private func keyboard(_ act: RunningAct, text: Bool = true) -> Keyboard {
        guard let el = look(act).element else { return Keyboard() }
        let k = ax.kind(el)
        return Keyboard(field: el, role: k?.role, text: text && k?.secure == false ? ax.string(el, kAXValueAttribute) : nil)
    }

    private nonisolated static let oneLine: Set<String> = ["AXTextField", "AXSearchField", "AXComboBox"]

    /// Before Tab or Return with more text behind it: waits up to 500 ms until the app shows what was typed so far, so
    /// that the key is the only thing on its way, and returns what has the keyboard then. Throws when the app stays
    /// behind. `start`: what had the keyboard before `typed`. `typed` nil: not known.
    private func caughtUp(_ typed: String?, _ start: Keyboard, _ act: RunningAct) async throws -> Keyboard {
        var found = Keyboard(), since = clock(), asked = false
        let begin = clock()
        let done = try await until(500, every: 10, act) {
            let f = look(act)
            guard let el = f.element else {
                (found, since) = (Keyboard(), clock())
                // An app that never says it.
                return f.isNobody && !act.saw
            }
            guard let k = ax.kind(el) else { return false }
            let now = Keyboard(field: el, role: k.role, text: k.secure ? nil : ax.string(el, kAXValueAttribute))
            if found.field.map({ !CFEqual($0, el) }) ?? true || found.text != now.text { since = clock() }
            found = now
            // It has no text to compare with. Or it stopped answering: then it does not say what it is either.
            guard let text = now.text else { return ax.kind(el) != nil }
            let moved = start.field.map { !CFEqual($0, el) } ?? true
            if !moved, let typed, typed.isEmpty || Hands.times(typed, in: text) > Hands.times(typed, in: start.text ?? "") { return true }
            // The app wrote it in its own way, had the same text before, or went to the next field by itself.
            let other = moved || typed.map { text != start.text || Hands.times($0, in: text) > 0 } ?? true
            if other, clock() - since >= 200 { return true }
            // An editor that never shows its text.
            if !asked, clock() - begin >= 150 {
                asked = true
                return noPassword(around: el, page: true, act)
            }
            return false
        }
        guard done else { throw act.stuck }
        return found
    }

    /// After Tab or Return, before more text: the next field may be one for a password. Waits up to 500 ms until another
    /// field has the keyboard, or `old` shows that it took the key and kept the keyboard, and throws when neither
    /// happens. `typed`: what `old` was sent before the key.
    private func nextField(_ old: Keyboard, _ typed: String?, tab: Bool, _ act: RunningAct) async throws {
        var last: AXUIElement?, was = old.text, took = false, silent = false, asked = false
        let begin = clock()
        let done = try await until(500, every: 10, later: true, act) {
            let f = look(act), before = last
            guard let now = f.element, let k = ax.kind(now) else {
                if !f.isNobody { silent = true }
                (last, took) = (nil, false)
                return false
            }
            if k.secure { throw act.error("secure", old: "secure field") }
            last = now
            if let field = old.field, !CFEqual(field, now) {
                took = false
                // A page that is still loading has the keyboard itself, until one of its fields takes it.
                return k.role != "AXWebArea" && before.map { CFEqual($0, now) } ?? false
            }
            if old.field != nil, let text = ax.string(now, kAXValueAttribute) {
                if let was, Hands.took(text, was, typed, lines: !Hands.oneLine.contains(k.role)) {
                    if took { return true }
                    took = true
                } else { (was, took) = (text, false) }
            }
            // A Tab stays in its window. Return can bring up something new, but not in a canvas or a grid of an app.
            let stays = tab || !Hands.oneLine.union(["AXButton", "AXLink", "AXMenuItem", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXRadioButton"]).contains(k.role)
            if !asked, stays, clock() - begin >= (tab ? 150 : 350) {
                asked = true
                return noPassword(around: now, page: tab, act)
            }
            return false
        }
        // An app that never says what has the keyboard got all of the wait.
        if !done, old.field != nil || act.saw || silent { throw act.stuck }
    }

    /// The window around `el` has no field for a password, so the keyboard cannot go to one there. False also when the
    /// app does not show all of the window within 150 ms. `page`: a web page may be in it.
    private func noPassword(around el: AXUIElement, page: Bool, _ act: RunningAct) -> Bool {
        let end = min(clock() + 150, act.end)
        var top = el, role = ax.kind(el)?.role
        while role != "AXWindow" {
            guard role != nil, clock() < end, let up = ax.element(top, kAXParentAttribute) else { return false }
            (top, role) = (up, clock() < end ? ax.kind(up)?.role : nil)
        }
        var todo = [top], met = false
        while let cur = todo.popLast() {
            guard clock() < end, let n = ax.node(cur), !n.secure else { return false }
            // An empty page is one that the app does not show.
            if n.role == "AXWebArea", !page || n.children.isEmpty { return false }
            met = met || CFEqual(cur, el)
            todo += n.children
        }
        return met
    }

    /// Letters and digits only: apps change capitals, blanks and quotes.
    private nonisolated static func plain(_ s: String) -> String { String(s.lowercased().unicodeScalars.filter(CharacterSet.alphanumerics.contains).map(Character.init)) }

    /// How often `text` shows `typed`.
    private nonisolated static func times(_ typed: String, in text: String) -> Int {
        let t = plain(typed)
        return t.isEmpty ? text.components(separatedBy: typed).count - 1 : plain(text).components(separatedBy: t).count - 1
    }

    /// `now` shows that the field took a Tab or Return and kept the keyboard: it is empty, it has something else in place
    /// of what was typed, or, in a field of many `lines`, a Tab, a line break or blanks follow it. Not when `now` can
    /// come from `was` with only more of `typed` in it, over a selection or not: the key can still be on its way then.
    nonisolated static func took(_ now: String, _ was: String, _ typed: String?, lines: Bool) -> Bool {
        guard now != was, let typed else { return false }
        let n = units(now), w = units(was), t = units(typed)
        if late(n, w, t) { return false }
        if n.isEmpty || lines && blanksFollow(n, w, t) { return true }
        let a = plain(now), b = plain(was), c = plain(typed)
        return !c.isEmpty && b.contains(c) && !a.contains(c) && !late(Array(a.utf16), Array(b.utf16), Array(c.utf16))
    }

    /// Apps keep line breaks and blanks in their own way.
    private nonisolated static func units(_ s: String) -> [UInt16] {
        s.replacingOccurrences(of: "\r\n", with: "\n").utf16.map { [0x0D, 0x2028, 0x2029].contains($0) ? 0x0A : $0 == 0xA0 ? 0x20 : $0 }
    }

    /// `now` is `was` with the beginning of `typed` in it, in place of a selection or of a shorter beginning.
    private nonisolated static func late(_ now: [UInt16], _ was: [UInt16], _ typed: [UInt16]) -> Bool {
        if now == was { return true }
        let front = zip(now, was).prefix { $0 == $1 }.count, back = zip(now.reversed(), was.reversed()).prefix { $0 == $1 }.count
        return (0...front).contains { i in
            let n = max(1, now.count - i - min(back, was.count - i))
            return n <= typed.count && i + n <= now.count && now[i..<(i + n)] == typed[..<n]
        }
    }

    /// `now` is as `late` says, with blanks behind what was typed.
    private nonisolated static func blanksFollow(_ now: [UInt16], _ was: [UInt16], _ typed: [UInt16]) -> Bool {
        func blank(_ u: UInt16) -> Bool { [0x09, 0x0A, 0x20].contains(u) }
        func cut(_ s: ArraySlice<UInt16>) -> ArraySlice<UInt16> { s.dropLast(s.reversed().prefix(while: blank).count) }
        let front = zip(now, was).prefix { $0 == $1 }.count, rest = min(now.count, was.count) - front
        let end = now.count - zip(now.reversed(), was.reversed()).prefix(rest).prefix { $0 == $1 }.count
        let n = now[front..<end].reversed().prefix(while: blank).count
        guard n > 0, cut(now[..<end]).reversed().starts(with: cut(typed[...]).reversed()) else { return false }
        return (1...min(n, 64)).contains { late(Array(now[..<(end - $0)] + now[end...]), was, typed) }
    }

    // MARK: pointer

    /// Where the pointer is now.
    var pointer: () -> CGPoint = { CGEvent(source: nil)?.location ?? .zero }

    private func mouse(_ type: CGEventType, _ p: CGPoint, _ button: CGMouseButton = .left, count: Int = 1, _ mods: CGEventFlags = []) {
        guard let ev = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: button) else { return }
        if type != .mouseMoved { ev.setIntegerValueField(.mouseEventClickState, value: Int64(count)) }
        ev.flags = mods
        mark(ev)
        post(ev)
    }

    private func given(_ a: [String: Any]) -> CGPoint? {
        guard let x = a["x"] as? Double, let y = a["y"] as? Double else { return nil }
        return CGPoint(x: x, y: y)
    }

    /// One end of a drag, as an action of its own.
    private func end(_ a: [String: Any], _ name: String) -> [String: Any] {
        var e = a[name] as? [String: Any] ?? [:]
        (e["task"], e["snapshot"]) = (a["task"], a["snapshot"])
        return e
    }

    /// The place on the screen that an action means. `judged`: it is the one that robind judged. `labelled`: see `place`.
    private func point(_ a: [String: Any], _ act: RunningAct, judged: Bool = true, labelled: Bool = false) async throws -> CGPoint {
        try await inFront(act)
        guard a["el"] != nil else {
            guard let p = given(a) else { throw HErr("missing point") }
            guard displays().contains(where: { $0.contains(p) }) else { throw HErr("off_screen") }
            guard let hit = hitAt(p) else { throw HErr("no element at point") }
            if judged { try asJudged(act, self.judged(act, hit)) }
            // `under`: an older robind judged the click by this element, and the model named only the point.
            if labelled, a["under"] != nil {
                let want = try entry(a, "under")
                // Some apps answer with the group around a control: enough for a click by point.
                guard inside(hit, want.el) || inside(want.el, hit) else { throw act.error("covered", old: "a different element is at that point") }
                try unchanged(want, act)
            }
            return p
        }
        return try await place(try entry(a), act, pointer: true, at: given(a), judged: judged, labelled: labelled)
    }

    /// Moves the pointer there in small steps, when the user wants to see it.
    private func glide(to p: CGPoint, _ act: RunningAct) async throws {
        let from = pointer(), steps = Int(pointerSpeed.ms / 10)
        guard steps > 0 else { return }
        for i in 1...steps {
            try mayGoOn(act, keys: false)
            let t = Double(i) / Double(steps), k = t * t * (3 - 2 * t)
            mouse(.mouseMoved, CGPoint(x: from.x + (p.x - from.x) * k, y: from.y + (p.y - from.y) * k))
            await pause(10)
        }
    }

    private func click(_ a: [String: Any], _ act: RunningAct) async throws {
        let (button, down, up): (CGMouseButton, CGEventType, CGEventType)
        switch a["button"] as? String ?? "left" {
        case "left": (button, down, up) = (.left, .leftMouseDown, .leftMouseUp)
        case "right": (button, down, up) = (.right, .rightMouseDown, .rightMouseUp)
        case "middle": (button, down, up) = (.center, .otherMouseDown, .otherMouseUp)
        default: throw HErr("unknown button")
        }
        var mods: CGEventFlags = []
        for m in a["mods"] as? [String] ?? [] {
            guard let f = KeyParser.modifiers[m.lowercased()] else { throw HErr("unknown key") }
            mods.insert(f)
        }
        var p = try await point(a, act, labelled: true)
        if pointerSpeed != .instant {
            try await glide(to: p, act)
            // The screen had time to change.
            p = try await point(a, act, labelled: true)
        }
        if let el = ax.at(p) ?? (try? entry(a))?.el { try await guardPaste(el, act) }
        for n in 1...min(3, max(1, a["count"] as? Int ?? 1)) {
            if n > 1 { await pause(40) }
            try mayGoOn(act, keys: false)
            if n == 1 { mouse(.mouseMoved, p) }
            mouse(down, p, button, count: n, mods)
            await pause(30)
            mouse(up, p, button, count: n, mods)
        }
        ring(p)
    }

    /// Checks the destination against the look that named it. `expect` belongs to the source of the drag.
    private func checkDrop(_ target: AXEntry, at p: CGPoint, byPoint: Bool, dragged: AXUIElement? = nil, _ act: RunningAct) throws {
        guard !ownsPoint(p) else { throw HErr(ownInFront) }
        guard let node = ax.node(target.el), AXSnapshot.role(node) == target.role else {
            throw act.error("changed", old: "the control changed")
        }
        try unchanged(target, act, node)
        guard node.enabled else { throw HErr("disabled") }
        guard let hit = hitAt(p) else { throw HErr("no element at point") }
        if inside(hit, target.el) { return }

        // A point hit can name a group around the control. During a drag it can also name the item being dragged.
        // In either case the destination still has to be at the drop point.
        if let frame = node.frame, visible(target.el, frame)?.contains(p) == true {
            if byPoint, inside(target.el, hit) { return }
            if let dragged, inside(hit, dragged), !inside(target.el, dragged) { return }
        }
        throw act.error("covered", old: "a different element is at that point")
    }

    /// Holds the button down all the way. When it has to stop, it goes back and lets go where it began.
    private func drag(_ a: [String: Any], _ act: RunningAct) async throws {
        let destination = end(a, "to"), origin = end(a, "from")
        let byPoint = destination["el"] == nil
        let binding = byPoint ? "under" : "el"
        let target = destination[binding] == nil ? nil : try entry(destination, binding)
        var to = try await point(destination, act, judged: false), from = try await point(origin, act)
        if pointerSpeed != .instant {
            try await glide(to: from, act)
            // The screen had time to change.
            (to, from) = (try await point(destination, act, judged: false), try await point(origin, act))
        }
        // Letting go over an item of an open menu chooses it.
        if let el = ax.at(to) { try await guardPaste(el, act) }
        var dragged: AXUIElement?
        if let target {
            // Reject a snapshot that expired during the glide or the waits before picking anything up.
            if destination["snapshot"] != nil { _ = try entry(destination, binding) }
            dragged = (try? entry(origin))?.el ?? hitAt(from)
            try checkDrop(target, at: to, byPoint: byPoint, act)
        }
        try mayGoOn(act, keys: false)
        mouse(.mouseMoved, from)
        mouse(.leftMouseDown, from)
        do {
            // An app takes a moment to see the start of a drag, and the place where it ends.
            await pause(100)
            let steps = 20
            for i in 1...steps {
                try mayGoOn(act, keys: false)
                let k = Double(i) / Double(steps)
                mouse(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * k, y: from.y + (to.y - from.y) * k))
                await pause(12)
            }
            await pause(80)
            try mayGoOn(act, keys: false)
            if let target {
                // The item is already held. Use the cancellation result so the daemon does not repeat the gesture.
                do { try checkDrop(target, at: to, byPoint: byPoint, dragged: dragged, act) }
                catch { throw HErr("interrupted") }
                try mayGoOn(act, keys: false)
            }
        } catch {
            mouse(.leftMouseDragged, from)
            mouse(.leftMouseUp, from)
            throw error
        }
        mouse(.leftMouseUp, to)
    }

    /// The element at a point that robind meant: the one there, or one around it. macOS names the innermost, such as the
    /// text in a button.
    private func judged(_ act: RunningAct, _ hit: AXUIElement) -> AXUIElement {
        guard let e = act.expect, e.role != nil || e.label != nil else { return hit }
        var cur = hit
        for _ in 0..<30 {
            if let n = ax.node(cur), same(n, e.role, e.label) { return cur }
            guard let up = ax.element(cur, kAXParentAttribute) else { break }
            cur = up
        }
        return hit
    }

    private func scroll(_ a: [String: Any], _ act: RunningAct) async throws {
        var left = Int32(min(100, max(1, a["lines"] as? Double ?? min(10, max(1, a["amount"] as? Double ?? 3)) * 3)))
        let v: Int32, h: Int32
        switch a["dir"] as? String ?? "down" {
        case "up": (v, h) = (1, 0)
        case "down": (v, h) = (-1, 0)
        case "left": (v, h) = (0, 1)
        case "right": (v, h) = (0, -1)
        default: throw HErr("bad direction")
        }
        try await inFront(act)
        try mayGoOn(act, keys: false)
        var at = pointer()
        if a["el"] != nil {
            // A grey list can be scrolled.
            at = try await place(try entry(a), act, pointer: true, enabled: false)
            mouse(.mouseMoved, at)
        } else {
            try asJudged(act, nil)
            // The wheel turns what is under the pointer, which can be another app.
            if act.expect != nil, let f = ScreenWindow.front(of: act.pid, windows())?.frame, !f.contains(at) {
                at = CGPoint(x: f.midX, y: f.midY)
                mouse(.mouseMoved, at)
            }
        }
        while left > 0 {
            try mayGoOn(act, keys: false)
            let n = min(left, 10)
            guard let ev = CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 2, wheel1: v * n, wheel2: h * n, wheel3: 0) else { throw HErr("scroll failed") }
            ev.location = at
            mark(ev)
            post(ev)
            left -= n
            if left > 0 { await pause(15) }
        }
    }

    // MARK: open_app by name

    private static func appPath(_ name: String) -> String? {
        let dirs = ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities",
                    NSHomeDirectory() + "/Applications"]
        return dirs.map { "\($0)/\(name).app" }.first { FileManager.default.fileExists(atPath: $0) }
    }
}
