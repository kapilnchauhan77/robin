import AppKit
import ApplicationServices
import Carbon.HIToolbox

// The hands on a screen made of plain values. No event leaves this process, and no other app is read.

/// Each element is told apart by a process number that no program has. Keys that are "posted" to it do what they would
/// do in an app: letters go into the field that has the keyboard, Tab goes to the next one.
final class FakeScreen: AXAccess, @unchecked Sendable {
    var nodes: [pid_t: AXNode] = [:]
    var links: [pid_t: [String: AXUIElement]] = [:]
    var lists: [pid_t: [String: [AXUIElement]]] = [:]
    var texts: [pid_t: [String: String]] = [:]
    var owner: [pid_t: pid_t] = [:]
    var focus: AXUIElement?
    var tabOrder: [AXUIElement] = []
    /// A set of the focus arrives, or is ignored by the app.
    var takesFocus = true
    /// Elements that take a value without keys.
    var settable = true
    var pressed: [String] = []
    var pressAnswer = AXError.success
    var onPress: (AXUIElement) -> Void = { _ in }
    /// What came of keys and the mouse, in order.
    var events: [String] = []
    private var last: pid_t = 900_000
    private var allSelected = false

    static let app: pid_t = 4242

    @discardableResult
    func add(_ role: String, _ title: String? = nil, value: String? = nil, _ frame: CGRect = CGRect(x: 100, y: 100, width: 80, height: 20),
             in parent: AXUIElement? = nil, of pid: pid_t = FakeScreen.app, _ change: (inout AXNode) -> Void = { _ in }) -> AXUIElement {
        last += 1
        let el = AXUIElementCreateApplication(last)
        var n = AXNode(role: role, title: title, value: value, frame: frame)
        change(&n)
        nodes[last] = n
        owner[last] = pid
        if let parent {
            nodes[key(parent)]?.children.append(el)
            links[last, default: [:]][kAXParentAttribute] = parent
        }
        return el
    }

    func key(_ el: AXUIElement) -> pid_t { var p: pid_t = 0; AXUIElementGetPid(el, &p); return p }
    func change(_ el: AXUIElement, _ f: (inout AXNode) -> Void) { f(&nodes[key(el)]!) }
    func text(_ el: AXUIElement) -> String? { nodes[key(el)]?.value }

    func node(_ el: AXUIElement) -> AXNode? {
        guard var n = nodes[key(el)] else { return nil }
        n.focused = focus.map { CFEqual($0, el) } ?? false
        return n
    }
    func element(_ el: AXUIElement, _ attr: String) -> AXUIElement? { links[key(el)]?[attr] }
    func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement] { lists[key(el)]?[attr] ?? [] }
    func string(_ el: AXUIElement, _ attr: String) -> String? {
        let n = nodes[key(el)]
        switch attr {
        case kAXRoleAttribute: return n?.role
        case kAXSubroleAttribute: return n?.subrole
        case kAXTitleAttribute: return n?.title
        case kAXValueAttribute: return n?.value
        default: return texts[key(el)]?[attr]
        }
    }
    func pid(_ el: AXUIElement) -> pid_t { owner[key(el)] ?? key(el) }
    /// The app itself is an element too, once a test made one with this number.
    func app(_ pid: pid_t) -> AXUIElement { AXUIElementCreateApplication(pid) }
    func focused(_ pid: pid_t?) -> AXUIElement? { focus }
    /// The last element made that holds the point: the ones made later lie on top.
    func at(_ p: CGPoint) -> AXUIElement? {
        nodes.filter { $0.value.frame?.contains(p) ?? false }.keys.max().map { AXUIElementCreateApplication($0) }
    }
    func press(_ el: AXUIElement) -> AXError {
        pressed.append(nodes[key(el)]?.title ?? "")
        if pressAnswer == .success { onPress(el) }
        return pressAnswer
    }
    func set(_ el: AXUIElement, _ attr: String, _ v: CFTypeRef) -> AXError {
        if attr == kAXFocusedAttribute { if takesFocus { focus = el; allSelected = false }; return .success }
        guard attr == kAXValueAttribute, settable else { return .attributeUnsupported }
        nodes[key(el)]?.value = v as? String
        return .success
    }
    func canSet(_ el: AXUIElement, _ attr: String) -> Bool { settable }

    /// What the Mac would do with an event.
    func take(_ ev: CGEvent) {
        let p = ev.location, at = "\(Int(p.x)),\(Int(p.y))"
        switch ev.type {
        case .keyDown:
            var n = 0, chars = [UniChar](repeating: 0, count: 64)
            ev.keyboardGetUnicodeString(maxStringLength: 64, actualStringLength: &n, unicodeString: &chars)
            let code = ev.getIntegerValueField(.keyboardEventKeycode), cmd = ev.flags.contains(.maskCommand)
            events.append("\(cmd ? "cmd+" : "")\(ev.flags.contains(.maskShift) ? "shift+" : "")key \(code)")
            if cmd { allSelected = true; return }
            if code == 48 {
                if let f = focus, let i = tabOrder.firstIndex(where: { CFEqual($0, f) }), i + 1 < tabOrder.count { focus = tabOrder[i + 1] }
                return
            }
            guard let f = focus, [0, 36, 51].contains(code) else { return }
            if allSelected { nodes[key(f)]?.value = ""; allSelected = false }
            if code == 51 { return }
            nodes[key(f)]?.value = (nodes[key(f)]?.value ?? "") + (code == 36 ? "\n" : String(utf16CodeUnits: chars, count: n))
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            let b = ev.type == .leftMouseDown ? "left" : ev.type == .rightMouseDown ? "right" : "middle"
            events.append("\(b) down \(at) x\(ev.getIntegerValueField(.mouseEventClickState))\(ev.flags.contains(.maskCommand) ? " cmd" : "")")
            if let hit = self.at(p), AXSnapshot.textRoles.contains(nodes[key(hit)]?.role ?? "") || nodes[key(hit)]?.secure == true { focus = hit; allSelected = false }
        case .leftMouseUp, .rightMouseUp, .otherMouseUp: events.append("up \(at)")
        case .leftMouseDragged: events.append("drag \(at)")
        case .mouseMoved: events.append("move \(at)")
        case .scrollWheel:
            events.append("scroll \(ev.getIntegerValueField(.scrollWheelEventDeltaAxis1)),\(ev.getIntegerValueField(.scrollWheelEventDeltaAxis2))")
        default: break
        }
    }
}

extension Tests {
    /// Keeps what a `Hands` answers.
    @MainActor
    final class HandsRig {
        let screen = FakeScreen(), hands: Hands
        var front = FakeScreen.app
        var windows: [ScreenWindow] = []
        /// Called at every wait inside an action, with how many there were.
        var onPause: (Int) -> Void = { _ in }
        private var pauses = 0
        private(set) var answers: [[String: Any]] = []

        init() {
            let d = Daemon()
            hands = Hands(daemon: d, actions: Actions(daemon: d))
            hands.ax = screen
            hands.trusted = { true }
            hands.secureInput = { false }
            hands.frontPid = { [unowned self] in front }
            hands.frontApp = { "com.example.app" }
            hands.windows = { [unowned self] in windows }
            hands.post = { [unowned self] in screen.take($0) }
            hands.pause = { [unowned self] _ in pauses += 1; onPause(pauses); await Task.yield() }
            hands.answer = { [unowned self] in answers.append($0) }
        }

        /// The elements of a look, as `act` names them.
        func look(_ els: [String: AXUIElement]) {
            var w = AXWalk()
            for (id, el) in els {
                let n = screen.node(el)!
                w.entries[id] = AXEntry(el: el, role: n.secure ? "AXSecureTextField" : n.role, secure: n.secure, frame: n.frame ?? .zero)
            }
            _ = ElementStore.shared.replace(w)
        }

        /// Does one action. `expect`: nil for a robind that sends none.
        @discardableResult
        func act(_ action: [String: Any], expect: [String: Any]? = [:], id: String = "h1.1", during: (() -> Void)? = nil) -> [String: Any] {
            answers = []
            pauses = 0
            var m: [String: Any] = ["type": "act", "id": id, "task": "h1", "step": 1, "action": action]
            m["expect"] = expect
            hands.handle(m)
            during?()
            Tests.check(Tests.within { !self.answers.isEmpty }, "an answer to \(action["kind"] ?? "")")
            return answers.first ?? [:]
        }
    }

    static func handsTests() {
        aTabIntoAPasswordFieldStopsTheText()
        theUsersClickStopsTheText()
        theUsersClicksAndKeysCount()
        keysGoOnlyToTheAppTheyWereMeantFor()
        aValueIsSetOnlyInItsField()
    }

    static func aTabIntoAPasswordFieldStopsTheText() {
        let r = HandsRig(), s = r.screen
        let name = s.add("AXTextField", "Name", value: ""), pass = s.add("AXTextField", "Password") { $0.subrole = "AXSecureTextField" }
        s.focus = name
        s.tabOrder = [name, pass]
        var a = r.act(["kind": "type", "text": "Dana\tgeheim"])
        check(s.text(name) == "Dana" && s.text(pass) == nil, "no letter reaches the password field")
        check(a["ok"] as? Bool == false && a["error"] as? String == "secure" && a["typed"] as? Int == 5, "robind hears why, and how much was typed")
        s.focus = name
        a = r.act(["kind": "type", "text": "Dana\tgeheim"], expect: nil)
        check(a["error"] as? String == "the app did not answer: it may have part of the text" && s.text(pass) == nil, "an older robind hears that a part is there")
        s.focus = pass
        a = r.act(["kind": "type", "text": "geheim"], expect: nil)
        check(a["error"] as? String == "secure field" && a["typed"] == nil && s.text(pass) == nil, "and nothing is typed when it starts there")

        // The keyboard goes there on its own in the middle of a long text.
        let note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        r.onPause = { _ in if (s.text(note) ?? "").count >= 32 { s.focus = pass } }
        a = r.act(["kind": "type", "text": String(repeating: "abcd", count: 20)])
        check(a["error"] as? String == "secure" && a["typed"] as? Int == 32 && s.text(pass) == nil, "it looks again every 16 characters")
    }

    static func theUsersClickStopsTheText() {
        let r = HandsRig(), s = r.screen, note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        r.onPause = { n in if n == 2 { UserTouch.happened() } }
        var a = r.act(["kind": "type", "text": String(repeating: "\u{1F600}bcd", count: 20)])
        let typed = s.text(note) ?? ""
        check(a["error"] as? String == "interrupted" && a["ok"] as? Bool == false, "typing ends at the user's click")
        check(!typed.isEmpty && typed.count < 80 && a["typed"] as? Int == typed.unicodeScalars.count, "with the number of characters that are there")
        s.change(note) { $0.value = "" }
        r.onPause = { _ in }
        a = r.act(["kind": "type", "text": "The next text."])
        check(a["ok"] as? Bool == true && s.text(note) == "The next text.", "and a click before the next action does not stop that one")
    }

    /// What counts as the user's, by the event: not Robin's own, and not a move of the pointer.
    static func theUsersClicksAndKeysCount() {
        let input = UserInputMonitor(daemon: Daemon())
        func counts(_ type: CGEventType, robins: Bool = false, own: Bool = false) -> Int {
            let key = type == .keyDown
            let e = key ? CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)! : CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: .zero, mouseButton: type == .otherMouseDown ? .center : .left)!
            if robins { e.setIntegerValueField(.eventSourceUserData, value: robinEventMarker) }
            let n = UserTouch.count
            own ? input.own(NSEvent(cgEvent: e)!) : input.handle(NSEvent(cgEvent: e)!)
            return UserTouch.count - n
        }
        for t in [CGEventType.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown] {
            check(counts(t) == 1 && counts(t, own: true) == 1, "event \(t.rawValue) of the user stops Robin, also in a window of Robin's")
            check(counts(t, robins: true) == 0, "Robin's own does not")
        }
        check(counts(.mouseMoved) == 0, "nor does the pointer")
    }

    static func keysGoOnlyToTheAppTheyWereMeantFor() {
        let r = HandsRig(), s = r.screen, note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        r.front = 7
        var a = r.act(["kind": "key", "keys": "down"], expect: ["pid": 4242])
        check(a["error"] as? String == "wrong_app" && s.events.isEmpty, "no key goes to another app")
        a = r.act(["kind": "type", "text": "Hello"], expect: ["pid": 4242])
        check(a["error"] as? String == "wrong_app" && s.text(note) == "", "nor a letter")
        r.onPause = { n in if n == 5 { r.front = FakeScreen.app } }
        a = r.act(["kind": "type", "text": "Hello"], expect: ["pid": 4242])
        check(a["ok"] as? Bool == true && s.text(note) == "Hello", "an app that is still opening gets its text once it is in front")

        r.onPause = { _ in if (s.text(note) ?? "").count > 16 { r.front = 7 } }
        a = r.act(["kind": "type", "text": String(repeating: "x", count: 64)], expect: ["pid": 4242])
        check(a["error"] as? String == "wrong_app" && a["typed"] as? Int == 16 && s.text(note)?.count == 21, "it stops when another app comes to the front")

        r.front = FakeScreen.app
        r.onPause = { _ in }
        s.events = []
        r.windows = [ScreenWindow(id: 9, pid: 77, owner: "SecurityAgent", layer: 1000, frame: CGRect(x: 0, y: 0, width: 400, height: 200))]
        for x in [["kind": "type", "text": "secret"], ["kind": "key", "keys": "return"]] {
            check(r.act(x)["error"] as? String == "alert" && s.events.isEmpty, "\(x["kind"]!) under a macOS alert")
        }
        r.windows[0].owner = "Mail"
        check(r.act(["kind": "key", "keys": "down"])["ok"] as? Bool == true, "another window is no alert")
    }

    static func aValueIsSetOnlyInItsField() {
        let r = HandsRig(), s = r.screen
        let page = s.add("AXWebArea"), field = s.add("AXTextField", "City", value: "Bonn", in: page), other = s.add("AXTextArea", "Letter", value: "Dear Dana")
        r.look(["e1": field])
        s.focus = other
        s.takesFocus = false
        var a = r.act(["kind": "set_value", "el": "e1", "text": "Delft"])
        check(a["error"] as? String == "changed" && s.text(other) == "Dear Dana" && s.events.isEmpty, "no select-all when the keyboard stays elsewhere")
        s.takesFocus = true
        a = r.act(["kind": "set_value", "el": "e1", "text": "Delft"])
        check(a["ok"] as? Bool == true && s.text(field) == "Delft" && s.events.first?.hasPrefix("cmd+") == true, "a field of a web page is typed into, so the page hears of it")
        a = r.act(["kind": "set_value", "el": "e1", "text": ""])
        check(a["ok"] as? Bool == true && s.text(field) == "", "and can be emptied")
        let native = s.add("AXTextField", "Street", value: "")
        r.look(["e2": native])
        s.events = []
        a = r.act(["kind": "set_value", "el": "e2", "text": "Main 1"])
        check(a["ok"] as? Bool == true && s.text(native) == "Main 1" && s.events.isEmpty, "a native field takes the value at once")
        s.change(native) { $0.subrole = "AXSecureTextField" }
        a = r.act(["kind": "set_value", "el": "e2", "text": "geheim"])
        check(a["error"] as? String == "secure" && s.text(native) == "Main 1", "one that turned into a password field does not")
    }
}
