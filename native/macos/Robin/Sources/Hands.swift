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
    /// With the error `interrupted`: the characters that were typed.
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

/// One `act` while it runs.
@MainActor
final class RunningAct {
    let id: String
    let expect: Expect?
    /// The app that gets the keys: the one robind judged, or the one in front when the action began.
    var pid: pid_t?
    /// Clicks and keys of the user before it began.
    private let touches = UserTouch.count
    /// Characters typed so far, in Unicode scalars, as robind counts them.
    var typed = 0
    /// When the windows were last looked through for a macOS alert.
    var alertAt = -Double.infinity

    init(_ id: String = "", _ expect: Expect? = nil, pid: pid_t? = nil) {
        self.id = id
        self.expect = expect
        self.pid = expect?.pid.map(pid_t.init) ?? pid
    }

    var stopped: Bool { UserTouch.count != touches }

    /// An error as this robind reads it: one that sends no `expect` knows only the older phrases.
    func error(_ code: String, old: String? = nil) -> HErr { HErr(expect == nil ? old ?? code : code) }
}

struct KeyCombo { let code: CGKeyCode; let flags: CGEventFlags; let printable: Bool }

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

    static func parse(_ s: String, _ layout: KeyLayout) -> KeyCombo? {
        let parts = s.lowercased().split(separator: "+", omittingEmptySubsequences: false)
            .map { $0.trimmingCharacters(in: .whitespaces) }
        guard let key = parts.last, !key.isEmpty else { return nil }
        var flags: CGEventFlags = []
        for m in parts.dropLast() {
            switch m {
            case "cmd", "command", "meta": flags.insert(.maskCommand)
            case "shift": flags.insert(.maskShift)
            case "alt", "option", "opt": flags.insert(.maskAlternate)
            case "ctrl", "control": flags.insert(.maskControl)
            case "fn": flags.insert(.maskSecondaryFn)
            default: return nil
            }
        }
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
            return KeyCombo(code: c, flags: flags, printable: true)
        }
        if key.count == 1, let ch = key.first, let c = chars[ch] { return KeyCombo(code: CGKeyCode(c), flags: flags, printable: true) }
        return nil
    }
}

/// Executes `act{id, task, step, action}` and answers `act_result`. Events it posts carry `robinEventMarker`.
@MainActor
final class Hands {
    private let daemon: Daemon
    private let actions: Actions
    private let store = ElementStore.shared
    private let source: CGEventSource?
    /// The process of the app in front.
    var frontPid: () -> pid_t? = { NSWorkspace.shared.frontmostApplication?.processIdentifier }
    var frontApp: () -> String? = { NSWorkspace.shared.frontmostApplication?.bundleIdentifier }
    /// The accessibility calls, the windows on the screen, and whether macOS keeps what is typed to one app now.
    var ax: any AXAccess = MacAX()
    var windows: () -> [ScreenWindow] = { ScreenWindow.all() }
    var secureInput: () -> Bool = { IsSecureEventInputEnabled() }
    var trusted: () -> Bool = { AXIsProcessTrusted() }
    /// Waits this many milliseconds.
    var pause: (Double) async -> Void = { try? await Task.sleep(nanoseconds: UInt64($0 * 1_000_000)) }
    /// Sends `act_result`.
    lazy var answer: ([String: Any]) -> Void = { [daemon] in daemon.send($0) }
    /// Sends one key or mouse event to the Mac.
    var post: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    /// `pointer_speed`: how the pointer goes to a click. Not used yet: it is there at once.
    enum PointerSpeed: String { case instant, fast, balanced, slow }
    var pointerSpeed = PointerSpeed.instant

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
        let kind = a["kind"] as? String ?? ""
        let act = RunningAct(id, (m["expect"] as? [String: Any]).map(Expect.init), pid: frontPid())
        let t0 = nowMs()
        Task { @MainActor in
            var out: HOutcome
            do { out = try await self.perform(kind, a, act) }
            catch let e as HErr { out = HOutcome(ok: false, error: e.msg) }
            catch { out = HOutcome(ok: false, error: "failed") }
            if !out.ok && act.typed > 0 { out.typed = act.typed }
            let r = out.message(id)
            log("act \(id) kind=\(kind) ok=\(r["ok"] as? Bool ?? false) ms=\(Int(nowMs() - t0))")
            self.answer(r)
        }
    }

    /// `act_cancel`: an action that takes time stops half way and answers `interrupted`. Not used yet: every action runs
    /// to its end, as it does for a robind that sends no `act_cancel`.
    func cancel(_ id: String) { log("act_cancel \(id)") }

    /// The action presses Esc: robind stops a task or lesson when the user does, so that one must not count.
    static func pressesEsc(_ action: [String: Any]?) -> Bool {
        let keys = (action?["keys"] as? [String]) ?? (action?["keys"] as? String).map { [$0] } ?? []
        return keys.contains { ["esc", "escape"].contains($0.lowercased()) }
    }

    // MARK: dispatch

    private func perform(_ kind: String, _ a: [String: Any], _ act: RunningAct) async throws -> HOutcome {
        switch kind {
        case "wait":
            let ms = min(3000, max(0, (a["ms"] as? Double) ?? 0))
            try? await Task.sleep(nanoseconds: UInt64(ms * 1_000_000))
            return HOutcome(ok: true)
        case "open_app":
            guard let path = (a["path"] as? String) ?? (a["name"] as? String).flatMap(Hands.appPath) else { throw HErr("app not found") }
            return await withCheckedContinuation { c in
                actions.openApp(path: path) { ok, err in c.resume(returning: HOutcome(ok: ok, error: err)) }
            }
        case "open_url":
            let (ok, err) = actions.openURL(a["url"] as? String)
            return HOutcome(ok: ok, error: err)
        case "skill":
            guard let name = a["name"] as? String else { throw HErr("missing name") }
            let args = a["args"] as? [String: Any] ?? [:]
            return await withCheckedContinuation { c in
                Skills.run(name, args) { ok, err, data in c.resume(returning: HOutcome(ok: ok, error: err, data: data)) }
            }
        default: break
        }
        try refuseOwn(kind, a)
        guard trusted() else { throw HErr("accessibility not allowed") }
        switch kind {
        case "press":
            let e = try entry(a)
            try mayGoOn(act, keys: false)
            let r = ax.press(e.el)
            guard r == .success else { throw HErr(Hands.axMessage(r, press: true)) }
        case "focus":
            try focus(try entry(a))
        case "set_value":
            try await setValue(a, act)
        case "type":
            guard let text = a["text"] as? String else { throw HErr("missing text") }
            try await typeText(text, act)
        case "key":
            guard let k = a["keys"] as? String, let combo = KeyParser.parse(k, .current()) else { throw HErr("unknown key") }
            try await inFront(act)
            try mayGoOn(act, keys: true)
            if combo.printable, combo.flags.intersection([.maskCommand, .maskControl]).isEmpty { try guardSecureFocus(act) }
            postKey(combo.code, combo.flags)
        case "click":
            try await click(a, act)
        case "scroll":
            try scroll(a, act)
        default:
            throw HErr("unknown kind")
        }
        return HOutcome(ok: true)
    }

    /// Robin must not change its own settings or answer its own cards.
    private func refuseOwn(_ kind: String, _ a: [String: Any]) throws {
        guard ["type", "key", "click", "scroll", "press", "focus", "set_value"].contains(kind) else { return }
        var own = frontPid() == getpid()
        // A panel of Robin's can have the keyboard while another app is in front (a lesson's answer field).
        if kind == "type" || kind == "key" { own = own || NSApp?.keyWindow != nil }
        let target = try? entry(a)
        if let target {
            own = own || ax.pid(target.el) == getpid()
        }
        // Click and scroll go to the window at a point, whatever app is in front.
        if kind == "click", let x = a["x"] as? Double, let y = a["y"] as? Double { own = own || Hands.isOwn(at: CGPoint(x: x, y: y)) }
        if kind == "scroll", let p = target.map(center) ?? CGEvent(source: nil)?.location { own = own || Hands.isOwn(at: p) }
        if own { throw HErr(ownInFront) }
    }

    /// A click there would land in a window of Robin's. The ink and the mark let clicks through and do not count.
    private static func isOwn(at p: CGPoint) -> Bool {
        let n = NSWindow.windowNumber(at: Coords.toAppKit(CGRect(origin: p, size: .zero)).origin, belowWindowWithWindowNumber: 0)
        return NSApp?.window(withWindowNumber: n) != nil
    }

    // MARK: before each event

    /// An app that was just opened takes a moment to come to the front.
    private func inFront(_ act: RunningAct) async throws {
        guard act.expect?.pid != nil else { return }
        for _ in 0..<25 where frontPid() != act.pid && !act.stopped { await pause(20) }
    }

    /// Called before every event. Throws when the user took over, or when the event would go to another app than the one
    /// it was meant for.
    private func mayGoOn(_ act: RunningAct, keys: Bool) throws {
        if act.stopped { throw HErr("interrupted") }
        if keys { try refuseOwn("type", [:]) }
        if let pid = act.pid, frontPid() != pid { throw HErr("wrong_app") }
        // An alert of macOS has the keyboard without being the app in front.
        if keys, nowMs() - act.alertAt > 100 {
            act.alertAt = nowMs()
            if ScreenWindow.alert(windows()) { throw HErr("alert") }
        }
    }

    // MARK: elements

    private func entry(_ a: [String: Any]) throws -> AXEntry {
        if let s = a["snapshot"] as? String, s != store.snapshot { throw HErr("stale snapshot") }
        guard let id = a["el"] as? String, let e = store.entry(id) else { throw HErr("unknown element") }
        return e
    }

    private func focus(_ e: AXEntry) throws {
        let r = ax.set(e.el, kAXFocusedAttribute, kCFBooleanTrue)
        guard r == .success else { throw HErr(Hands.axMessage(r, press: false)) }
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

    /// Refuses typing while the focused element is a secure field (or the focus cannot be read under secure input).
    private func guardSecureFocus(_ act: RunningAct) throws {
        if let f = ax.focused(frontPid()) {
            if ax.node(f)?.secure ?? secureInput() { throw act.error("secure", old: "secure field") }
        } else if secureInput() {
            throw act.error("secure", old: "secure field")
        }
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

    private func center(_ e: AXEntry) -> CGPoint {
        let f = ax.node(e.el)?.frame ?? e.frame
        return CGPoint(x: f.midX, y: f.midY)
    }

    // MARK: set_value, type, key

    private func setValue(_ a: [String: Any], _ act: RunningAct) async throws {
        let e = try entry(a)
        guard let text = a["text"] as? String else { throw HErr("missing text") }
        guard let n = ax.node(e.el) else { throw HErr("element is gone") }
        if e.secure || n.secure { throw act.error("secure", old: "secure field") }
        guard AXSnapshot.textRoles.contains(e.role) else { throw HErr("not a text field") }
        try await inFront(act)
        try mayGoOn(act, keys: true)
        try focus(e)
        // A web page can miss a value that was set without keys.
        if !inWebPage(e.el), ax.canSet(e.el, kAXValueAttribute), ax.set(e.el, kAXValueAttribute, text as CFString) == .success,
           ax.string(e.el, kAXValueAttribute) == text { return }
        try await typeOver(e.el, text, act)
    }

    /// Selects all in `field` and types over it. Waits up to 300 ms for the keyboard to be there: Cmd-A anywhere else
    /// would select, and the text replace, something the user never named.
    private func typeOver(_ field: AXUIElement, _ text: String, _ act: RunningAct) async throws {
        for _ in 0..<15 where !hasFocus(field) { await pause(20) }
        guard hasFocus(field) else { throw act.error("changed", old: "the field did not take the keyboard") }
        try mayGoOn(act, keys: true)
        try guardSecureFocus(act)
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
        do { try await typeParts(text, act) } catch {
            throw act.expect == nil && act.typed > 0 ? HErr(appHasPart) : error
        }
    }

    private func typeParts(_ text: String, _ act: RunningAct) async throws {
        try await inFront(act)
        try mayGoOn(act, keys: true)
        try guardSecureFocus(act)
        var br: CGEventFlags = []
        if text.contains(where: \.isNewline) {
            let role = ax.focused(frontPid()).flatMap { ax.string($0, kAXRoleAttribute) }
            br = Hands.lineBreak(role: role, app: frontApp())
        }
        var chunk = ""
        func flush() async throws {
            guard !chunk.isEmpty else { return }
            try mayGoOn(act, keys: true)
            try guardSecureFocus(act)
            postKey(0, [], unicode: chunk)
            act.typed += chunk.unicodeScalars.count
            chunk = ""
            await pause(5)
        }
        for ch in text {
            guard ch.isNewline || ch == "\t" else {
                chunk.append(ch)
                if chunk.utf16.count >= 16 { try await flush() }
                continue
            }
            try await flush()
            try mayGoOn(act, keys: true)
            let before = ax.focused(frontPid())
            postKey(ch == "\t" ? 48 : 36, ch == "\t" ? [] : br)
            act.typed += ch.unicodeScalars.count
            await pause(5)
            // The next field may be one for a password: wait until the keyboard is there. Shift-Return stays in its field.
            if ch == "\t" || br.isEmpty {
                for _ in 0..<15 where before.map({ old in ax.focused(frontPid()).map { CFEqual($0, old) } ?? false }) ?? true { await pause(10) }
            }
        }
        try await flush()
    }

    // MARK: pointer

    private func mouse(_ type: CGEventType, _ p: CGPoint) {
        guard let ev = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: .left) else { return }
        if type != .mouseMoved { ev.setIntegerValueField(.mouseEventClickState, value: 1) }
        mark(ev)
        post(ev)
    }

    private func click(_ a: [String: Any], _ act: RunningAct) async throws {
        guard let x = a["x"] as? Double, let y = a["y"] as? Double else { throw HErr("missing point") }
        let p = CGPoint(x: x, y: y)
        let want: AXEntry? = a["el"] == nil ? nil : try entry(a)
        guard let hit = ax.at(p) else { throw HErr("no element at point") }
        if let want, !inside(hit, want.el) { throw act.error("covered", old: "a different element is at that point") }
        try await inFront(act)
        try mayGoOn(act, keys: false)
        mouse(.mouseMoved, p)
        mouse(.leftMouseDown, p)
        await pause(30)
        mouse(.leftMouseUp, p)
    }

    private func scroll(_ a: [String: Any], _ act: RunningAct) throws {
        let dir = a["dir"] as? String ?? "down"
        let amount = Int32(min(10, max(1, (a["amount"] as? Double) ?? 3)))
        var at = CGEvent(source: nil)?.location ?? .zero
        try mayGoOn(act, keys: false)
        if a["el"] != nil {
            at = center(try entry(a))
            mouse(.mouseMoved, at)
        }
        let lines = amount * 3
        var v: Int32 = 0, h: Int32 = 0
        switch dir {
        case "up": v = lines
        case "down": v = -lines
        case "left": h = lines
        case "right": h = -lines
        default: throw HErr("bad direction")
        }
        guard let ev = CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 2, wheel1: v, wheel2: h, wheel3: 0) else {
            throw HErr("scroll failed")
        }
        ev.location = at
        mark(ev)
        post(ev)
    }

    // MARK: open_app by name

    private static func appPath(_ name: String) -> String? {
        let dirs = ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities",
                    NSHomeDirectory() + "/Applications"]
        return dirs.map { "\($0)/\(name).app" }.first { FileManager.default.fileExists(atPath: $0) }
    }
}
