import AppKit
import ApplicationServices
import Carbon.HIToolbox

struct HErr: Error { let msg: String; init(_ m: String) { msg = m } }

/// Result of one `act`. `data` goes to the model and never to the log.
struct HOutcome: @unchecked Sendable {
    var ok: Bool
    var error: String?
    var data: Any?
}

/// The app took the action but did not say so in time. robind counts it as unknown and never repeats it blindly.
let appSilent = "the app did not answer: it may have worked"

let ownInFront = "Robin's own settings are in front"

/// robind ends the task on it (`IGNORED` in hands.rs).
let ignoredApp = "ignored app"
let otherInFront = "another app is in front"

/// The task no longer waits for an act (Stop, or it took too long): what has not happened yet does not happen.
final class ActStop: @unchecked Sendable {
    static let error = "stopped"
    private let lock = NSLock()
    private var on = false
    func set() { lock.lock(); on = true; lock.unlock() }
    var isSet: Bool { lock.lock(); defer { lock.unlock() }; return on }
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
    /// Sends one key or pointer event to the Mac.
    var post: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    var trusted: () -> Bool = { AXIsProcessTrusted() }
    /// The names of the app whose window is at a point, nil for the app in front.
    var owner: @MainActor (CGPoint?) -> [String] = Hands.names(at:)
    /// The names of the browser that would open a page.
    var browser: (URL) -> [String] = { NSWorkspace.shared.urlForApplication(toOpen: $0).map { AppNames(at: $0).all } ?? [] }
    /// The element at a point.
    var hit: @MainActor (CGPoint) -> AXUIElement? = Hands.element(at:)
    /// The label an element has now.
    var label: (AXUIElement) -> String? = AXSnapshot.label(of:)
    /// Whether an element has the keyboard focus now.
    var focused: (AXUIElement) -> Bool = AXSnapshot.isFocused
    /// The element that has it in an app now.
    var focusedElement: (pid_t) -> AXUIElement? = AXSnapshot.focusedElement(of:)
    private var running: [String: ActStop] = [:]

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
        let exclude = m["exclude"] as? [String] ?? []
        let stop = ActStop()
        running[id] = stop
        let kind = a["kind"] as? String ?? ""
        let t0 = nowMs()
        Task { @MainActor in
            var out: HOutcome
            do { out = try await self.perform(kind, a, exclude, stop) }
            catch let e as HErr { out = HOutcome(ok: false, error: e.msg) }
            catch { out = HOutcome(ok: false, error: "failed") }
            self.running[id] = nil
            var r: [String: Any] = ["type": "act_result", "id": id, "ok": out.ok, "t_done": nowMs()]
            if let e = out.error { r["error"] = e }
            if let d = out.data { r["data"] = d }
            if !JSONSerialization.isValidJSONObject(r) { r["data"] = nil; r["ok"] = false; r["error"] = "unserialisable data" }
            log("act \(id) kind=\(kind) ok=\(r["ok"] as? Bool ?? false) ms=\(Int(nowMs() - t0))")
            self.daemon.send(r)
        }
    }

    /// `act_cancel`.
    func cancel(_ id: String) { running[id]?.set() }

    // MARK: dispatch

    private func perform(_ kind: String, _ a: [String: Any], _ exclude: [String], _ stop: ActStop) async throws -> HOutcome {
        // The stop came while the app was busy. What follows, up to the first event, runs in one go: no later stop fits in.
        if stop.isSet { throw HErr(ActStop.error) }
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
            if !exclude.isEmpty, let u = (a["url"] as? String).flatMap(URL.init(string:)), ScreenLook.ignored(browser(u), exclude) { throw HErr(ignoredApp) }
            let (ok, err) = actions.openURL(a["url"] as? String)
            return HOutcome(ok: ok, error: err)
        case "skill":
            guard let name = a["name"] as? String else { throw HErr("missing name") }
            let args = a["args"] as? [String: Any] ?? [:]
            return await withCheckedContinuation { c in
                Skills.run(name, args, stop) { ok, err, data in c.resume(returning: HOutcome(ok: ok, error: err, data: data)) }
            }
        default: break
        }
        try refuseOwn(kind, a)
        if !exclude.isEmpty, ScreenLook.ignored(owner(point(kind, a)), exclude) { throw HErr(ignoredApp) }
        guard trusted() else { throw HErr("accessibility not allowed") }
        // What goes to the app in front is for the one robind saw there.
        if ["type", "key", "click", "set_value"].contains(kind), a["snapshot"] as? String == store.snapshot, let pid = store.pid, let front = frontPid(), front != pid {
            throw HErr(otherInFront)
        }
        switch kind {
        case "press":
            let e = try entry(a)
            try unchanged(e)
            // A press that opens a dialog or does slow work answers late.
            AXUIElementSetMessagingTimeout(e.el, 3)
            let r = AXUIElementPerformAction(e.el, kAXPressAction as CFString)
            guard r == .success else { throw HErr(Hands.axMessage(r, press: true)) }
        case "focus":
            try focus(try entry(a))
        case "set_value":
            try await setValue(a, stop)
        case "type":
            guard let text = a["text"] as? String else { throw HErr("missing text") }
            try focusStays(a)
            try guardSecureFocus()
            try await typeText(text, stop)
        case "key":
            guard let k = a["keys"] as? String, let combo = KeyParser.parse(k, .current()) else { throw HErr("unknown key") }
            try focusStays(a)
            if combo.printable, combo.flags.intersection([.maskCommand, .maskControl]).isEmpty { try guardSecureFocus() }
            postKey(combo.code, combo.flags)
        case "click":
            try await click(a)
        case "scroll":
            try scroll(a)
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
            var pid: pid_t = 0
            AXUIElementGetPid(target.el, &pid)
            own = own || pid == getpid()
        }
        if let p = point(kind, a) { own = own || Hands.isOwn(at: p) }
        if own { throw HErr(ownInFront) }
    }

    /// Click and scroll go to the window at a point, whatever app is in front. Nil for the rest.
    private func point(_ kind: String, _ a: [String: Any]) -> CGPoint? {
        if kind == "click", let x = a["x"] as? Double, let y = a["y"] as? Double { return CGPoint(x: x, y: y) }
        return kind == "scroll" ? (try? entry(a)).map(center) ?? CGEvent(source: nil)?.location : nil
    }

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

    private static func element(at p: CGPoint) -> AXUIElement? {
        let sys = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(sys, 0.25)
        var hit: AXUIElement?
        return AXUIElementCopyElementAtPosition(sys, Float(p.x), Float(p.y), &hit) == .success ? hit : nil
    }

    // MARK: elements

    private func entry(_ a: [String: Any], _ key: String = "el") throws -> AXEntry {
        if let s = a["snapshot"] as? String, s != store.snapshot { throw HErr("stale snapshot") }
        guard let id = a[key] as? String, let e = store.entry(id) else { throw HErr("unknown element") }
        return e
    }

    /// A page can give its button another label ("Continue" becomes "Place order"): robind judged the one it saw.
    private func unchanged(_ e: AXEntry) throws {
        guard let now = label(e.el) else { throw HErr("element is gone or its app did not respond") }
        guard AXSnapshot.sameLabel(now, e.label) else { throw HErr("the control changed") }
    }

    /// `into`: the control that had the focus when robind judged a key or a text. It goes nowhere else.
    private func focusStays(_ a: [String: Any]) throws {
        guard a["into"] != nil else { return }
        let e = try entry(a, "into")
        try unchanged(e)
        // One that the list lacks may not say itself that it has the focus: its app did.
        let unlisted = a["into"] as? String == AXWalk.focusId
        let stays = unlisted ? store.pid.flatMap(focusedElement).map { CFEqual($0, e.el) } ?? false : focused(e.el)
        guard stays else { throw HErr("another control has the focus") }
    }

    private func focus(_ e: AXEntry) throws {
        let r = AXUIElementSetAttributeValue(e.el, kAXFocusedAttribute as CFString, kCFBooleanTrue)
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
    private func guardSecureFocus() throws {
        let sys = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(sys, 0.25)
        if let f = AXu.element(sys, kAXFocusedUIElementAttribute) {
            if AXu.isSecure(f) { throw HErr("secure field") }
        } else if IsSecureEventInputEnabled() {
            throw HErr("secure field")
        }
    }

    private func center(_ e: AXEntry) -> CGPoint {
        let f = AXu.frame(e.el) ?? e.frame
        return CGPoint(x: f.midX, y: f.midY)
    }

    // MARK: set_value, type, key

    private func setValue(_ a: [String: Any], _ stop: ActStop) async throws {
        let e = try entry(a)
        guard let text = a["text"] as? String else { throw HErr("missing text") }
        if e.secure || AXu.isSecure(e.el) { throw HErr("secure field") }
        guard ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"].contains(e.role) else { throw HErr("not a text field") }
        try unchanged(e)
        try focus(e)
        var settable: DarwinBoolean = false
        if AXUIElementIsAttributeSettable(e.el, kAXValueAttribute as CFString, &settable) == .success, settable.boolValue,
           AXUIElementSetAttributeValue(e.el, kAXValueAttribute as CFString, text as CFString) == .success {
            if let back = AXu.string(e.el, kAXValueAttribute), back != text {} else { return }
        }
        // Fallback: select all, then type over it.
        try guardSecureFocus()
        if let all = KeyParser.parse("cmd+a", .current()) { postKey(all.code, all.flags) }
        try? await Task.sleep(nanoseconds: 60_000_000)
        try await typeText(text, stop)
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

    func typeText(_ text: String, _ stop: ActStop = ActStop()) async throws {
        let app = frontPid()
        var br: CGEventFlags = []
        if text.contains(where: \.isNewline) {
            let sys = AXUIElementCreateSystemWide()
            AXUIElementSetMessagingTimeout(sys, 0.25)
            let role = AXu.element(sys, kAXFocusedUIElementAttribute).flatMap { AXu.string($0, kAXRoleAttribute) }
            br = Hands.lineBreak(role: role, app: NSWorkspace.shared.frontmostApplication?.bundleIdentifier)
        }
        var chunk = ""
        var typed = false
        func key(_ code: CGKeyCode, _ flags: CGEventFlags, unicode: String? = nil) { typed = true; postKey(code, flags, unicode: unicode) }
        func flush() { if !chunk.isEmpty { key(0, [], unicode: chunk); chunk = "" } }
        for ch in text {
            // The settings window or another app can come to the front while Robin types, and the user can say stop. robind
            // must know that a part is there: the whole text again would double it (`unknown_outcome` in hands.rs goes by
            // these first words).
            if chunk.isEmpty {
                do {
                    try refuseOwn("type", [:])
                    if stop.isSet { throw HErr(ActStop.error) }
                    if frontPid() != app { throw HErr(otherInFront) }
                } catch { throw typed ? HErr("the app did not answer: it may have part of the text") : error }
            }
            if ch.isNewline { flush(); key(36, br); try? await Task.sleep(nanoseconds: 5_000_000); continue }
            if ch == "\t" { flush(); key(48, []); continue }
            chunk.append(ch)
            if chunk.utf16.count >= 16 { flush(); try? await Task.sleep(nanoseconds: 5_000_000) }
        }
        flush()
    }

    // MARK: pointer

    private func mouse(_ type: CGEventType, _ p: CGPoint) {
        guard let ev = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: .left) else { return }
        if type != .mouseMoved { ev.setIntegerValueField(.mouseEventClickState, value: 1) }
        mark(ev)
        post(ev)
    }

    private func click(_ a: [String: Any]) async throws {
        guard let x = a["x"] as? Double, let y = a["y"] as? Double else { throw HErr("missing point") }
        let p = CGPoint(x: x, y: y)
        // `under`: robind judged the click by this element, and the model named only the point.
        let want: AXEntry? = a["el"] != nil ? try entry(a) : a["under"] != nil ? try entry(a, "under") : nil
        guard let there = hit(p) else { throw HErr("no element at point") }
        if let want {
            // Some apps answer with the group around a control: enough for a click by point.
            guard Hands.isInside(there, want.el) || (a["el"] == nil && Hands.isInside(want.el, there)) else { throw HErr("a different element is at that point") }
            try unchanged(want)
        }
        mouse(.mouseMoved, p)
        mouse(.leftMouseDown, p)
        try? await Task.sleep(nanoseconds: 30_000_000)
        mouse(.leftMouseUp, p)
    }

    private static func isInside(_ el: AXUIElement, _ outer: AXUIElement) -> Bool {
        var cur = el
        for _ in 0..<30 {
            if CFEqual(cur, outer) { return true }
            guard let up = AXu.element(cur, kAXParentAttribute) else { return false }
            cur = up
        }
        return false
    }

    private func scroll(_ a: [String: Any]) throws {
        let dir = a["dir"] as? String ?? "down"
        let amount = Int32(min(10, max(1, (a["amount"] as? Double) ?? 3)))
        var at = CGEvent(source: nil)?.location ?? .zero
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
