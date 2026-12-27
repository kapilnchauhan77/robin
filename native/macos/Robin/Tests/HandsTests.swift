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
    /// What an element does with Tab (48) or Return (36). False: what any field does.
    var takes: [pid_t: (Int64) -> Bool] = [:]
    /// The app says what has the keyboard. It is busy and answers no question.
    var says = true
    var hangs: () -> Bool = { false }
    /// Called at every question that an app has to answer, and how often all of an element, or its text, was read.
    var onAsk: () -> Void = {}
    private(set) var reads: [pid_t: Int] = [:]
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
        onAsk()
        if hangs() { return nil }
        reads[key(el), default: 0] += 1
        guard var n = nodes[key(el)] else { return nil }
        n.focused = focus.map { CFEqual($0, el) } ?? false
        return n
    }
    func element(_ el: AXUIElement, _ attr: String) -> AXUIElement? {
        onAsk()
        if hangs() { return nil }
        return links[key(el)]?[attr] ?? (attr == kAXFocusedUIElementAttribute ? focus : nil)
    }
    func link(_ el: AXUIElement, _ attr: String, _ to: AXUIElement?) { links[key(el), default: [:]][attr] = to }
    func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement] { onAsk(); return hangs() ? [] : lists[key(el)]?[attr] ?? [] }
    func string(_ el: AXUIElement, _ attr: String) -> String? {
        onAsk()
        if hangs() { return nil }
        if attr == kAXValueAttribute { reads[key(el), default: 0] += 1 }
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
    func kind(_ el: AXUIElement) -> (role: String, secure: Bool)? {
        onAsk()
        return hangs() ? nil : nodes[key(el)].map { ($0.role, $0.secure) }
    }
    func keyboard(_ pid: pid_t?) -> KeyFocus {
        onAsk()
        return hangs() ? .silent : says ? focus.map(KeyFocus.at) ?? .nobody : .nobody
    }
    /// The last element made that holds the point: the ones made later lie on top.
    func at(_ p: CGPoint) -> AXUIElement? {
        nodes.filter { $0.value.frame?.contains(p) ?? false }.keys.max().map { AXUIElementCreateApplication($0) }
    }
    func press(_ el: AXUIElement) -> AXError {
        if hangs() { return .cannotComplete }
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
            if [36, 48].contains(code), let f = focus, takes[key(f)]?(code) ?? false { return }
            if code == 48 {
                if let f = focus, let i = tabOrder.firstIndex(where: { CFEqual($0, f) }), i + 1 < tabOrder.count { focus = tabOrder[i + 1] }
                return
            }
            // Arrows and other keys that write nothing have characters of their own.
            guard let f = focus, [0, 36, 51].contains(code) || chars[0] >= 0x20 && chars[0] < 0xF700 && chars[0] != 0x7F else { return }
            if allSelected { nodes[key(f)]?.value = ""; allSelected = false }
            if code == 51 { return }
            let value = (nodes[key(f)]?.value ?? "") + (code == 36 ? "\n" : String(utf16CodeUnits: chars, count: n))
            nodes[key(f)]?.value = value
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
        /// Milliseconds since it was made. An event gets to the app `lag` ms after it was posted and never before the app
        /// stops hanging. A question to an app that hangs takes 250 ms.
        private(set) var time = 0.0
        var lag = 0.0, hangsUntil = 0.0
        private var coming: [(at: Double, event: CGEvent)] = []
        /// Called with the key, after it was posted.
        var onKey: (Int64) -> Void = { _ in }
        /// Characters and keys that were posted.
        private(set) var posted = 0

        func pass(_ ms: Double) {
            time += ms
            while let e = coming.first, e.at <= time { coming.removeFirst(); screen.take(e.event) }
        }
        /// The app gets to do all that it was sent.
        func settle() { pass(1_000_000) }

        private func send(_ e: CGEvent) {
            let at = max(time + lag, hangsUntil, coming.last?.at ?? 0)
            at <= time ? screen.take(e) : coming.append((at, e))
            guard e.type == .keyDown else { return }
            var n = 0, chars = [UniChar](repeating: 0, count: 64)
            e.keyboardGetUnicodeString(maxStringLength: 64, actualStringLength: &n, unicodeString: &chars)
            let code = e.getIntegerValueField(.keyboardEventKeycode)
            posted += code == 0 ? String(utf16CodeUnits: chars, count: n).unicodeScalars.count : 1
            onKey(code)
        }
        var rings: [CGPoint] = []
        private(set) var answers: [[String: Any]] = []

        init() {
            let d = Daemon()
            hands = Hands(daemon: d, actions: Actions(daemon: d))
            hands.ax = screen
            hands.quickAX = screen
            hands.displays = { [CGRect(x: 0, y: 0, width: 1440, height: 900)] }
            hands.ownsPoint = { _ in false }
            hands.trusted = { true }
            hands.secureInput = { false }
            hands.frontPid = { [unowned self] in front }
            hands.frontApp = { "com.example.app" }
            hands.windows = { [unowned self] in windows }
            screen.hangs = { [unowned self] in time < hangsUntil }
            screen.onAsk = { [unowned self] in if time < hangsUntil { pass(min(250, hangsUntil - time)) } }
            hands.clock = { [unowned self] in time }
            hands.post = { [unowned self] in send($0) }
            hands.pause = { [unowned self] in pass($0); pauses += 1; onPause(pauses); await Task.yield() }
            hands.ring = { [unowned self] in rings.append($0) }
            hands.answer = { [unowned self] in answers.append($0) }
        }

        /// The elements of a look, as `act` names them.
        func look(_ els: [String: AXUIElement]) {
            var w = AXWalk()
            let by = Dictionary(uniqueKeysWithValues: els.map { (Int($0.key.dropFirst())!, $0.value) })
            for i in 1...by.keys.max()! {
                guard let el = by[i], let n = screen.node(el) else { w.rows.append(ListedElement(el: AXUIElementCreateApplication(pid_t(800_000 + i)))); continue }
                w.rows.append(ListedElement(el: el, role: AXSnapshot.role(n), label: AXSnapshot.label(n, screen), frame: n.frame ?? .zero, secure: n.secure))
            }
            _ = ElementStore.shared.replace(w)
        }

        /// Does one action. `expect`: nil for a robind that sends none.
        @discardableResult
        func act(_ action: [String: Any], expect: [String: Any]? = [:], id: String = "h1.1", task: String = "h1", snapshot: String? = nil, during: (() -> Void)? = nil) -> [String: Any] {
            answers = []
            pauses = 0
            var m: [String: Any] = ["type": "act", "id": id, "task": task, "step": 1, "action": action]
            m["expect"] = expect
            m["snapshot"] = snapshot
            hands.handle(Tests.sent(m))
            during?()
            Tests.check(Tests.within { !self.answers.isEmpty }, "an answer to \(action["kind"] ?? "")")
            return answers.first ?? [:]
        }
    }

    /// A message as it comes from robind: every number can be read as any kind of number.
    static func sent(_ m: [String: Any]) -> [String: Any] {
        try! JSONSerialization.jsonObject(with: JSONSerialization.data(withJSONObject: m)) as! [String: Any]
    }

    static func handsTests() {
        aTabIntoAPasswordFieldStopsTheText()
        textWaitsUntilTheNextFieldHasTheKeyboard()
        noTextGetsPastAnAppThatHangsOrLags()
        noFormGivesAPasswordFieldItsText()
        anEditorThatKeepsTheKeyboardGetsAllOfTheText()
        whatShowsThatAFieldTookTheKey()
        noWaitIsLongerThanItsLimit()
        nothingIsPastedIntoAPasswordField()
        noItemOfAnOpenMenuPastesIntoAPasswordField()
        aLongTextIsNotReadAgainAtEveryPart()
        theUsersClickStopsTheText()
        theUsersClicksAndKeysCount()
        keysGoOnlyToTheAppTheyWereMeantFor()
        aValueIsSetOnlyInItsField()
        nothingIsPressedWhenTheScreenIsNotTheJudgedOne()
        aControlThatCannotBeUsedSaysWhy()
        aButtonThatWakesUpAsAnotherOneIsLeftAlone()
        whatIsHalfInSightIsUsedWhereItShows()
        aClickFollowsItsElement()
        theAnswerSaysWhatIsInFront()
        theAnswerWaitsForTheNewFocus()
        aKeyAfterTabStaysWithTheReportedField()
        aNewRobindGetsNothingOfTheOldOne()
        aCancelStopsWhatTakesTime()
        everyClickIsTheOneThatWasAskedFor()
        dragTests()
        theWheelTurnsOverTheRightWindow()
        aListOfKeysIsCheckedAsAWhole()
        aMenuItemIsChosenByItsPath()
        aFieldAtAPointGetsItsText()
        undoPutsBackOnlyWhatRobinChanged()
        robinsOwnWindowsAreLeftAlone()
    }

    static func everyClickIsTheOneThatWasAskedFor() {
        let r = HandsRig(), s = r.screen, row = s.add("AXRow", "Report")
        r.look(["e1": row])
        check(r.act(["kind": "click", "el": "e1", "button": "right"])["ok"] as? Bool == true && s.events == ["move 140,110", "right down 140,110 x1", "up 140,110"], "right button")
        check(r.rings == [CGPoint(x: 140, y: 110)], "the user sees where")
        s.events = []
        r.act(["kind": "click", "x": 140.0, "y": 110.0, "button": "middle", "mods": ["cmd"]])
        check(s.events == ["move 140,110", "middle down 140,110 x1 cmd", "up 140,110"], "middle button with Command")
        s.events = []
        r.act(["kind": "click", "el": "e1", "count": 3])
        check(s.events.filter { $0.contains("down") } == (1...3).map { "left down 140,110 x\($0)" }, "a triple click counts up")
        s.events = []
        for bad in [["button": "side"], ["mods": ["hyper"]]] as [[String: Any]] {
            check(r.act(bad.merging(["kind": "click", "el": "e1"]) { $1 })["ok"] as? Bool == false && s.events.isEmpty, "\(bad): no other click in its place")
        }
        check(r.act(["kind": "click", "x": 5000.0, "y": 10.0])["error"] as? String == "off_screen", "a point on no display")
        r.act(["kind": "move", "el": "e1"])
        check(s.events == ["move 140,110"], "a move presses nothing")

        // The user sees the pointer go there, and the click lands where the element is when it arrives.
        s.events = []
        r.hands.pointer = { CGPoint(x: 0, y: 0) }
        r.hands.pointerSpeed = .fast
        r.onPause = { n in if n == 7 { s.change(row) { $0.frame = CGRect(x: 100, y: 200, width: 80, height: 20) } } }
        r.act(["kind": "click", "el": "e1"])
        let xs = s.events.prefix(7).compactMap { Int($0.dropFirst(5).prefix { $0 != "," }) }
        check(xs.count == 7 && xs == xs.sorted() && xs[0] > 0 && xs[0] < 20 && xs[6] == 140, "it glides: \(xs)")
        check(s.events.contains("left down 140,210 x1"), "to the element's place on arrival")
    }

    static func dragTests() {
        aDragThatStopsGoesBack()
        aDragKeepsItsDestination()
    }

    static func aDragThatStopsGoesBack() {
        let r = HandsRig(), s = r.screen
        let file = s.add("AXImage", "Letter", CGRect(x: 0, y: 0, width: 20, height: 20)), bin = s.add("AXGroup", "Bin", CGRect(x: 200, y: 100, width: 20, height: 20))
        r.look(["e1": file, "e2": bin])
        let drag: [String: Any] = ["kind": "drag", "from": ["el": "e1"], "to": ["el": "e2"]]
        check(r.act(drag)["ok"] as? Bool == true, "a drag")
        check(s.events.prefix(2) == ["move 10,10", "left down 10,10 x1"] && s.events.suffix(2) == ["drag 210,110", "up 210,110"], "from one to the other")
        check(s.events.filter { $0.hasPrefix("drag") }.count > 5, "in steps that an app can follow")
        s.events = []
        r.onPause = { n in if n == 8 { UserTouch.happened() } }
        check(r.act(drag)["error"] as? String == "interrupted" && s.events.suffix(2) == ["drag 10,10", "up 10,10"], "the user's click brings it back to where it was")
        s.events = []
        r.onPause = { _ in }
        check(r.act(["kind": "drag", "from": ["el": "e1"], "to": ["x": 9000.0, "y": 1.0]])["error"] as? String == "off_screen" && s.events.isEmpty, "nothing is picked up without a place to go")
    }

    static func aDragKeepsItsDestination() {
        let r = HandsRig(), s = r.screen
        let frame = CGRect(x: 200, y: 100, width: 20, height: 20)
        let bin = s.add("AXGroup", "Folder", frame)
        let start = CGRect(x: 0, y: 0, width: 20, height: 20)
        let file = s.add("AXImage", "Letter", start)
        let expect: [String: Any] = ["pid": FakeScreen.app, "role": "AXImage", "label": "Letter"]
        let element = ["el": "e2"]
        let point: [String: Any] = ["x": 210, "y": 110]
        var boundPoint = point
        boundPoint["under"] = "e2"
        r.look(["e1": file, "e2": bin])
        let snapshot = ElementStore.shared.snapshot()

        func drag(_ target: [String: Any], snapshot override: String? = nil) -> [String: Any] {
            s.events = []
            return r.act(["kind": "drag", "asked": true, "from": ["el": "e1"], "to": target], expect: expect, snapshot: override ?? snapshot)
        }

        s.change(bin) { $0.title = "Trash" }
        check(drag(element)["error"] as? String == "changed" && s.events.isEmpty, "an approved source does not approve a renamed destination")
        check(drag(boundPoint)["error"] as? String == "changed" && s.events.isEmpty, "a point bound to a renamed control is refused")
        s.change(bin) { $0.title = "Folder" }

        let cover = s.add("AXGroup", "Folder", frame)
        check(drag(element)["error"] as? String == "covered" && s.events.isEmpty, "a different control with the same label covers an element destination")
        check(drag(boundPoint)["error"] as? String == "covered" && s.events.isEmpty, "a point cannot drop on a different control with the same label")
        s.nodes[s.key(cover)] = nil
        check(drag(element, snapshot: "expired")["error"] as? String == "stale snapshot" && s.events.isEmpty, "an expired element snapshot cannot start a drag")

        r.hands.pointer = { .zero }
        r.hands.pointerSpeed = .fast
        r.onPause = { n in if n == 1 { s.change(bin) { $0.title = "Upload" } } }
        check(drag(element)["error"] as? String == "changed" && !s.events.contains { $0.contains("down") }, "a rename during gliding prevents mouse down")
        r.hands.pointerSpeed = .instant
        s.change(bin) { $0.title = "Folder" }

        s.change(file) { $0.enabled = false }
        r.onPause = { n in
            if n == 1 {
                s.change(file) { $0.enabled = true }
                s.change(bin) { $0.title = "Upload" }
            }
        }
        check(drag(element)["error"] as? String == "changed" && s.events.isEmpty, "a rename while the source wakes prevents mouse down")
        s.change(bin) { $0.title = "Folder" }

        r.onPause = { n in if n == 22 { s.change(bin) { $0.title = "Upload" } } }
        check(drag(element)["error"] as? String == "interrupted" &&
              s.events.contains("left down 10,10 x1") && s.events.filter { $0.hasPrefix("up") } == ["up 10,10"] &&
              s.events.suffix(2) == ["drag 10,10", "up 10,10"], "a late rename returns the held item and releases once at its source")
        s.change(bin) { $0.title = "Folder" }
        let destination = s.nodes[s.key(bin)]
        r.onPause = { n in if n == 8 { s.nodes[s.key(bin)] = nil } }
        check(drag(boundPoint)["error"] as? String == "interrupted" &&
              s.events.suffix(2) == ["drag 10,10", "up 10,10"] && s.events.filter { $0.hasPrefix("up") }.count == 1,
              "a bound point whose control disappears releases once at the source")
        s.nodes[s.key(bin)] = destination

        r.onPause = { n in if n == 22 { s.change(file) { $0.frame = frame } } }
        check(drag(element)["ok"] as? Bool == true && s.events.last == "up 210,110", "the dragged item can follow the pointer over an unchanged destination")
        s.change(file) { $0.frame = start }
        r.onPause = { _ in }
        check(drag(boundPoint)["ok"] as? Bool == true && s.events.last == "up 210,110", "an unchanged bound point works with a source expectation")
        s.change(bin) { $0.title = nil }
        check(drag(point)["ok"] as? Bool == true && s.events.last == "up 210,110", "approved unlabeled coordinates still work")
    }

    static func theWheelTurnsOverTheRightWindow() {
        let r = HandsRig(), s = r.screen
        func turned() -> Int { s.events.compactMap { $0.hasPrefix("scroll ") ? Int($0.dropFirst(7).prefix { $0 != "," }) : nil }.reduce(0, +) }
        r.hands.pointer = { CGPoint(x: 1300, y: 800) }
        r.windows = [ScreenWindow(id: 41, pid: 4242, frame: CGRect(x: 0, y: 0, width: 800, height: 600))]
        check(r.act(["kind": "scroll", "dir": "down", "lines": 45], expect: ["pid": 4242])["ok"] as? Bool == true && turned() == -45, "45 lines: \(turned())")
        check(s.events.first == "move 400,300", "over the window of the app, not over the one under the pointer")
        s.events = []
        r.act(["kind": "scroll", "dir": "up", "amount": 2.0], expect: nil)
        check(turned() == 6 && !s.events.contains { $0.hasPrefix("move") }, "as an older robind asks")
        s.events = []
        r.onPause = { n in if n == 2 { UserTouch.happened() } }
        check(r.act(["kind": "scroll", "dir": "down", "lines": 100])["error"] as? String == "interrupted" && turned() == -20, "a long one ends at the user's click")
        r.onPause = { _ in }
        s.events = []
        let win = s.add("AXWindow", "Letters", CGRect(x: 0, y: 0, width: 800, height: 600)), list = s.add("AXScrollArea", nil, CGRect(x: 0, y: 100, width: 400, height: 400), in: win) { $0.enabled = false }
        r.look(["e1": list])
        check(r.act(["kind": "scroll", "dir": "down", "lines": 5, "el": "e1"])["ok"] as? Bool == true && s.events.first == "move 200,300" && turned() == -5, "over the list that was named, also a grey one")
        s.events = []
        let over = s.add("AXWindow", "Alert", CGRect(x: 100, y: 200, width: 300, height: 200))
        check(r.act(["kind": "scroll", "dir": "down", "el": "e1"])["error"] as? String == "covered" && s.events.isEmpty, "not what lies over it")
        s.nodes[s.key(over)] = nil
        s.change(list) { $0.frame = CGRect(x: 0, y: 700, width: 400, height: 400) }
        check(r.act(["kind": "scroll", "dir": "down", "el": "e1"])["error"] as? String == "off_screen" && s.events.isEmpty, "nor one that is out of sight")
    }

    static func aListOfKeysIsCheckedAsAWhole() {
        let r = HandsRig(), s = r.screen, pass = s.add("AXTextField", "PIN") { $0.subrole = "AXSecureTextField" }
        check(r.act(["kind": "key", "keys": ["down", "down", "return"]])["ok"] as? Bool == true && s.events == ["key 125", "key 125", "key 36"], "in order")
        s.events = []
        for bad in [["down", "nokey"], Array(repeating: "down", count: 51), []] {
            check(r.act(["kind": "key", "keys": bad])["error"] as? String == "unknown key" && s.events.isEmpty, "\(bad.count) keys with a wrong one, or too many: none is pressed")
        }
        r.onPause = { n in if n == 1 { s.focus = pass } }
        check(r.act(["kind": "key", "keys": ["tab", "1", "2"]])["error"] as? String == "secure" && s.events == ["key 48"], "no letter goes into a password field that Tab reached")
        s.focus = nil
        s.events = []
        r.onPause = { n in if n == 2 { r.front = 7 } }
        check(r.act(["kind": "key", "keys": ["down", "down", "down"]])["error"] as? String == "wrong_app" && s.events.count == 2, "and none into another app")
    }

    static func aMenuItemIsChosenByItsPath() {
        let r = HandsRig(), s = r.screen, bar = s.add("AXMenuBar")
        s.link(s.app(FakeScreen.app), kAXMenuBarAttribute, bar)
        func menu(_ title: String, in p: AXUIElement) -> AXUIElement { s.add("AXMenu", in: s.add("AXMenuItem", title, in: p)) }
        let file = menu("File", in: bar), export = menu("Export", in: file)
        s.add("AXMenuItem", "Save As…", in: file)
        s.add("AXMenuItem", "PDF", in: export)
        let print = s.add("AXMenuItem", "Print…", in: file) { $0.enabled = false }
        check(r.act(["kind": "menu", "path": ["file", "Save as..."]])["ok"] as? Bool == true && s.pressed == ["Save As…"], "with the dots and capitals of the user")
        check(r.act(["kind": "menu", "path": ["File", "Export", "PDF"]])["ok"] as? Bool == true && s.pressed.last == "PDF" && s.events.isEmpty, "in a menu of a menu, and none opens on the screen")
        let n = s.pressed.count
        for path in [["File", "Close"], ["Export", "PDF"], ["File", "Export"], ["File"], ["File", ""], []] {
            check(r.act(["kind": "menu", "path": path])["error"] as? String == "no_menu" && s.pressed.count == n, "\(path): there is none")
        }
        check(r.act(["kind": "menu", "path": ["File", "Print"]])["error"] as? String == "disabled" && s.pressed.count == n, "a grey one")
        s.change(print) { $0.enabled = true }
        r.front = 7
        check(r.act(["kind": "menu", "path": ["File", "Print"]], expect: ["pid": 4242])["error"] as? String == "wrong_app" && s.pressed.count == n, "not while another app is in front")
        r.front = FakeScreen.app
        check(r.act(["kind": "menu", "path": ["File", "Export", "PDF"]], expect: ["pid": 4242, "label": "HTML"])["error"] as? String == "changed" && s.pressed.count == n, "nor another item than the judged one")
    }

    static func aFieldAtAPointGetsItsText() {
        let r = HandsRig(), s = r.screen
        let cell = s.add("AXTextField", nil, value: "old"), pass = s.add("AXTextField", nil, CGRect(x: 100, y: 300, width: 80, height: 20)) { $0.subrole = "AXSecureTextField" }
        s.add("AXButton", "Go", CGRect(x: 100, y: 500, width: 80, height: 20))
        check(r.act(["kind": "set_value", "x": 110.0, "y": 110.0, "text": "new"])["ok"] as? Bool == true && s.text(cell) == "new", "the text takes the place of the old one")
        check(r.act(["kind": "set_value", "x": 110.0, "y": 310.0, "text": "geheim"])["error"] as? String == "secure" && s.text(pass) == nil, "never in a password field")
        s.focus = cell
        check(r.act(["kind": "set_value", "x": 110.0, "y": 510.0, "text": "lost"])["ok"] as? Bool == false && s.text(cell) == "new", "nor in the field that had the keyboard before")
    }

    static func undoPutsBackOnlyWhatRobinChanged() {
        let r = HandsRig(), s = r.screen
        let page = s.add("AXWebArea"), city = s.add("AXTextField", "City", value: "Bonn"), web = s.add("AXTextField", "Town", value: "Ghent", CGRect(x: 100, y: 200, width: 80, height: 20), in: page)
        let pass = s.add("AXTextField", "PIN", CGRect(x: 100, y: 300, width: 80, height: 20)) { $0.subrole = "AXSecureTextField" }
        r.look(["e1": city, "e2": web, "e3": pass])
        for (id, el, old) in [("e1", city, "Bonn"), ("e2", web, "Ghent")] {
            check(r.act(["kind": "set_value", "el": id, "text": "Delft"])["undo"] as? Bool == true && s.text(el) == "Delft", "\(id): robind hears that it can be undone")
            check(r.act(["kind": "undo", "step": 1])["ok"] as? Bool == true && s.text(el) == old, "\(id): the old text is back")
            check(r.act(["kind": "undo", "step": 1])["error"] as? String == "cannot_undo", "\(id): once")
        }
        s.focus = city
        check(r.act(["kind": "type", "text": " on Rhine"])["undo"] as? Bool == true && s.text(city) == "Bonn on Rhine", "typed text")
        r.act(["kind": "undo", "step": 1])
        check(s.text(city) == "Bonn", "goes again")
        r.act(["kind": "type", "text": "!"])
        s.change(city) { $0.value = "Bonn! and more" }
        check(r.act(["kind": "undo", "step": 1])["error"] as? String == "cannot_undo" && s.text(city) == "Bonn! and more", "what the user wrote after it stays")
        s.change(city) { $0.value = "Bonn!" }
        r.hands.handle(["type": "act", "id": "h2.1", "task": "h2", "step": 1, "action": ["kind": "wait", "ms": 0]])
        check(within { r.answers.contains { $0["id"] as? String == "h2.1" } }, "another task does something")
        check(r.act(["kind": "undo", "step": 1])["error"] as? String == "cannot_undo", "a new task forgets the texts of the one before")
        s.focus = pass
        check(r.act(["kind": "undo", "step": 7])["error"] as? String == "cannot_undo", "a step that changed no text")
        for (now, old, new, yes) in [("abXYZ", "ab", "XYZ", true), ("aXYZb", "ab", "XYZ", true), ("aXb", "a12b", "X", true), ("a\r\nb", "a", "\nb", true),
                                     ("abXYZ?", "ab", "XYZ", false), ("cXYZ", "ab", "XYZ", false), ("ab", "ab", "XYZ", false), ("abab", "ab", "ab", true)] {
            check(Hands.left(now, old: old, new: new, all: false) == yes, "\(now) from \(old) and \(new)")
        }
    }

    static func robinsOwnWindowsAreLeftAlone() {
        let r = HandsRig(), s = r.screen, card = s.add("AXButton", "Yes", of: getpid()), file = s.add("AXImage", "Letter", CGRect(x: 0, y: 0, width: 20, height: 20))
        r.look(["e1": card, "e2": file])
        r.hands.ownsPoint = { $0.x > 1000 }
        let to: [String: Any] = ["x": 1100.0, "y": 50.0]
        for a in [["kind": "click", "el": "e1"], ["kind": "move", "el": "e1"], ["kind": "drag", "from": ["el": "e2"], "to": to], ["kind": "drag", "from": to, "to": ["el": "e2"]],
                  to.merging(["kind": "set_value", "text": "no"]) { $1 }, to.merging(["kind": "click", "button": "right"]) { $1 }] as [[String: Any]] {
            check(r.act(a)["error"] as? String == ownInFront && s.events.isEmpty, "\(a["kind"]!) on a window of Robin's")
        }
        r.front = getpid()
        for a in [["kind": "menu", "path": ["Robin", "Settings"]], ["kind": "undo", "step": 1], ["kind": "key", "keys": ["down"]]] as [[String: Any]] {
            check(r.act(a, expect: nil)["error"] as? String == ownInFront, "\(a["kind"]!) while Robin is in front")
        }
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
        let page = s.add("AXWebArea"), field = s.add("AXTextField", "City", value: "Bonn", in: page), other = s.add("AXTextArea", "Letter", value: "Dear Dana", CGRect(x: 100, y: 300, width: 80, height: 20))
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

    static func nothingIsPressedWhenTheScreenIsNotTheJudgedOne() {
        let r = HandsRig(), s = r.screen
        let win = s.add("AXWindow", "Draft", CGRect(x: 0, y: 0, width: 800, height: 600))
        let send = s.add("AXButton", " Send  now", in: win), box = s.add("AXTextArea", "Message", value: "", CGRect(x: 100, y: 200, width: 300, height: 200), in: win)
        let app = s.app(FakeScreen.app)
        s.link(app, kAXFocusedWindowAttribute, win)
        s.link(win, kAXDefaultButtonAttribute, send)
        s.focus = box
        r.look(["e1": send, "e2": box])
        r.windows = [ScreenWindow(id: 3, pid: 9, layer: 25, frame: CGRect(x: 0, y: 0, width: 900, height: 900)),
                     ScreenWindow(id: 40, pid: 4242, frame: CGRect(x: 0, y: 0, width: 30, height: 30)),
                     ScreenWindow(id: 41, pid: 4242, frame: CGRect(x: 0, y: 0, width: 800, height: 600))]
        let good: [String: Any] = ["pid": 4242, "window": 41, "role": "AXButton", "label": "send now", "focus": ["role": "AXTextArea", "label": "message"], "default": "Send now"]
        check(r.act(["kind": "press", "el": "e1"], expect: good)["ok"] as? Bool == true && s.pressed.count == 1, "the judged button is pressed")
        let wrong: [(String, Any)] = [("window", 42), ("role", "AXLink"), ("label", "Delete"), ("focus", ["role": "AXTextField", "label": "Message"]),
                                      ("focus", ["role": "AXTextArea", "label": "To"]), ("default", "Delete")]
        for (field, v) in wrong {
            var e = good
            e[field] = v
            let a = r.act(["kind": "press", "el": "e1"], expect: e)
            check(a["ok"] as? Bool == false && a["error"] as? String == "changed" && s.pressed.count == 1, "another \(field): not pressed")
        }
        for action in [["kind": "key", "keys": "return"], ["kind": "type", "text": "Hi"], ["kind": "set_value", "el": "e2", "text": "Hi"],
                       ["kind": "click", "el": "e1"], ["kind": "click", "x": 140.0, "y": 110.0]] as [[String: Any]] {
            let a = r.act(action, expect: ["pid": 4242, "default": "Delete"])
            check(a["error"] as? String == "changed" && s.events.isEmpty && s.text(box) == "", "\(action["kind"]!): nor anything else")
        }
        // The text in a button is what macOS names at a point.
        s.add("AXStaticText", value: "Send now", in: send)
        check(r.act(["kind": "click", "x": 140.0, "y": 110.0], expect: ["pid": 4242, "role": "AXButton", "label": "Send now"])["ok"] as? Bool == true, "a click on the word is a click on the button")
        s.nodes[s.key(send)] = nil
        check(r.act(["kind": "press", "el": "e1"], expect: good)["error"] as? String == "changed", "a button that is gone")
        check(r.act(["kind": "press", "el": "e1"], expect: nil)["error"] as? String == "element is gone", "as an older robind knows it")
    }

    static func aControlThatCannotBeUsedSaysWhy() {
        let r = HandsRig(), s = r.screen
        let win = s.add("AXWindow", "Form", CGRect(x: 0, y: 0, width: 800, height: 600))
        let list = s.add("AXScrollArea", nil, CGRect(x: 0, y: 50, width: 800, height: 400), in: win)
        let save = s.add("AXButton", "Save", in: list) { $0.enabled = false }
        r.look(["e1": save])
        check(r.act(["kind": "press", "el": "e1"])["error"] as? String == "disabled" && s.pressed.isEmpty, "greyed out")
        r.onPause = { n in if n == 10 { s.change(save) { $0.enabled = true } } }
        check(r.act(["kind": "press", "el": "e1"])["ok"] as? Bool == true, "one that wakes up within 300 ms is pressed")
        r.onPause = { _ in }
        s.change(save) { $0.frame = CGRect(x: 100, y: 480, width: 80, height: 20) }
        for kind in ["press", "click"] { check(r.act(["kind": kind, "el": "e1"])["error"] as? String == "off_screen" && s.events.isEmpty, "\(kind): scrolled out of its list") }
        s.change(save) { $0.frame = CGRect(x: 100, y: 100, width: 80, height: 20) }
        let over = s.add("AXWindow", "Alert", CGRect(x: 50, y: 50, width: 300, height: 200))
        for kind in ["press", "click"] { check(r.act(["kind": kind, "el": "e1"])["error"] as? String == "covered" && s.events.isEmpty, "\(kind): something lies over it") }
        check(r.act(["kind": "click", "el": "e1"], expect: nil)["error"] as? String == "a different element is at that point", "as an older robind knows it")
        s.owner[s.key(over)] = getpid()
        check(r.act(["kind": "press", "el": "e1"])["ok"] as? Bool == true, "Robin's own card over it does not stop a press")
        s.pressAnswer = .cannotComplete
        check(r.act(["kind": "press", "el": "e1"])["error"] as? String == "unknown", "an app that does not answer: maybe done")
        check(r.act(["kind": "press", "el": "e1"], expect: nil)["error"] as? String == appSilent, "as an older robind knows it")
    }

    static func aClickFollowsItsElement() {
        let r = HandsRig(), s = r.screen, tab = s.add("AXTab", "Inbox")
        r.look(["e1": tab])
        s.change(tab) { $0.frame = CGRect(x: 300, y: 140, width: 80, height: 20) }
        check(r.act(["kind": "click", "el": "e1"])["ok"] as? Bool == true && s.events.contains("left down 340,150 x1"), "at the place it has now")
        s.events = []
        check(r.act(["kind": "click", "el": "e1", "x": 105.0, "y": 104.0])["ok"] as? Bool == true && s.events.contains("left down 305,144 x1"), "and so does a point on it")
    }

    static func theAnswerSaysWhatIsInFront() {
        let r = HandsRig(), s = r.screen, app = s.app(FakeScreen.app)
        let win = s.add("AXWindow", "Letter to Dana", CGRect(x: 0, y: 0, width: 800, height: 600)), sheet = s.add("AXSheet", nil, CGRect(x: 100, y: 0, width: 400, height: 300), in: win)
        s.add("AXStaticText", value: "Delete this letter?", in: sheet)
        s.add("AXStaticText", value: "It cannot be\n brought back.", in: s.add("AXGroup", in: sheet))
        let del = s.add("AXButton", "Delete", in: sheet), pin = s.add("AXTextField", "PIN", in: sheet) { $0.subrole = "AXSecureTextField" }
        s.link(app, kAXFocusedWindowAttribute, win)
        s.link(win, kAXDefaultButtonAttribute, del)
        r.look(["e7": pin])
        r.windows = [ScreenWindow(id: 41, pid: 4242, frame: CGRect(x: 0, y: 0, width: 800, height: 600))]
        s.focus = pin
        var a = r.act(["kind": "key", "keys": "home"])
        let after = a["after"] as? [String: Any], focus = after?["focus"] as? [String: Any]
        check(after?["pid"] as? Int == 4242 && after?["window"] as? Int == 41 && after?["title"] as? String == "Letter to Dana", "app, window and title")
        check(after?["layer"] as? String == "sheet" && after?["dialog"] as? String == "Delete this letter? It cannot be brought back." && after?["default"] as? String == "Delete", "the question on top, and what Return does")
        check(focus?["id"] as? String == "e7" && focus?["secure"] as? Bool == true && focus?["label"] as? String == "PIN", "where the keyboard is")
        a = r.act(["kind": "press", "el": "e9"])
        check(a["ok"] as? Bool == false && a["after"] != nil, "also when the action failed")
        check(r.act(["kind": "key", "keys": "home"], expect: nil)["after"] == nil, "an older robind does not get it")
    }

    static func aCancelStopsWhatTakesTime() {
        let r = HandsRig(), s = r.screen, note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        var a = r.act(["kind": "wait", "ms": 15_000], id: "h2.3") { r.hands.cancel("h2.2"); r.hands.cancel("h2.3") }
        check(a["error"] as? String == "interrupted", "a wait ends at act_cancel")
        let legacy = r.act(["kind": "wait", "ms": 15_000], expect: nil, id: "h2.8") { r.hands.cancel("h2.8") }
        check(legacy["error"] as? String == "stopped" && legacy["after"] == nil, "an older daemon gets the original cancellation response")
        r.onPause = { n in if n == 2 { r.hands.cancel("h2.4") } }
        a = r.act(["kind": "type", "text": String(repeating: "abcd", count: 20)], id: "h2.4")
        check(a["error"] as? String == "interrupted" && a["typed"] as? Int == 32 && s.text(note)?.count == 32, "and so does a text")
        var waited = 0.0
        r.hands.pause = { waited += $0; await Task.yield() }
        r.hands.cancel("h2.5")
        check(r.act(["kind": "wait", "ms": 60_000], id: "h2.5")["ok"] as? Bool == true && waited == 15_000, "a wait is 15 seconds at most, and a cancel from before does not count")
        waited = 0
        check(r.act(["kind": "wait", "ms": 400]) { UserTouch.happened() }["ok"] as? Bool == true && waited == 400, "the user's click does not end a wait")
    }

    static func textWaitsUntilTheNextFieldHasTheKeyboard() {
        let r = HandsRig(), s = r.screen
        let name = s.add("AXTextField", "Name", value: ""), town = s.add("AXTextField", "Town", value: ""), pass = s.add("AXTextField", "Password") { $0.subrole = "AXSecureTextField" }
        /// The app moves the keyboard at the 30th wait after each Tab, and stays at each place for a while.
        func slowly(_ order: [AXUIElement?]) {
            (s.focus, s.events) = (order[0], [])
            var due: [Int] = [], seen = 0, at = 0
            r.onPause = { n in
                let tabs = s.events.filter { $0 == "key 48" }.count
                if tabs > seen { due.append(max(n + 30, (due.last ?? 0) + 10)); seen = tabs }
                if let d = due.first, n >= d { due.removeFirst(); at += 1; s.focus = order[at] }
            }
        }
        slowly([name, pass])
        var a = r.act(["kind": "type", "text": "Dana\tgeheim"])
        check(a["error"] as? String == "secure" && a["typed"] as? Int == 5 && s.text(name) == "Dana" && s.text(pass) == nil, "a password field that comes 300 ms after the Tab gets nothing, and neither does the one before")
        slowly([name, town, pass])
        a = r.act(["kind": "type", "text": "\t\tgeheim"])
        check(a["error"] as? String == "secure" && s.text(town) == "" && s.text(pass) == nil, "with two Tabs the second place counts")
        slowly([name, pass])
        a = r.act(["kind": "key", "keys": ["tab", "1"]])
        check(a["error"] as? String == "secure" && s.events == ["key 48"], "a digit after a Tab waits too")
        slowly([name, town])
        s.change(name) { $0.value = "" }
        a = r.act(["kind": "type", "text": "Dana\tDelft"])
        check(a["ok"] as? Bool == true && s.text(name) == "Dana" && s.text(town) == "Delft", "a plain field gets its text")

        // Nobody says where the keyboard went, or it stays.
        for to in [nil, name] as [AXUIElement?] {
            slowly([name, to])
            s.change(name) { $0.value = "" }
            a = r.act(["kind": "type", "text": "Dana\tDelft"])
            check(a["error"] as? String == "changed" && a["typed"] as? Int == 5 && s.text(name) == "Dana", "focus \(to == nil ? "unknown" : "unchanged"): the text ends there")
        }
        slowly([name, name])
        check(r.act(["kind": "type", "text": "Dana\tDelft"], expect: nil)["error"] as? String == appHasPart, "as an older robind knows it")

        // A text of many lines keeps the keyboard and takes the Tab.
        let note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        s.events = []
        var tabs = 0
        r.onPause = { _ in if s.events.filter({ $0 == "key 48" }).count > tabs { tabs += 1; s.change(note) { $0.value! += "\t" } } }
        r.hands.frontApp = { "com.apple.TextEdit" }
        a = r.act(["kind": "type", "text": "a\tb\nc"])
        check(a["ok"] as? Bool == true && s.text(note) == "a\tb\nc", "a table in a text goes on: \(s.text(note) ?? "")")
    }

    /// A web page with a name, a reason of many lines, a town and a password, in the order of Tab.
    @MainActor
    struct Form {
        let r = HandsRig(), page: AXUIElement, name: AXUIElement, reason: AXUIElement, town: AXUIElement, pass: AXUIElement
        var s: FakeScreen { r.screen }

        init() {
            let s = r.screen
            page = s.add("AXWebArea", in: s.add("AXWindow", "Sign in", CGRect(x: 0, y: 0, width: 800, height: 600)))
            name = s.add("AXTextField", "Name", value: "", in: page)
            reason = s.add("AXTextArea", "Reason", value: "", in: page)
            town = s.add("AXTextField", "Town", value: "", in: page)
            pass = s.add("AXTextField", "Password", in: page) { $0.subrole = "AXSecureTextField" }
        }

        func order(_ fields: AXUIElement...) { (s.tabOrder, s.focus) = (fields, fields[0]) }
    }

    static func noTextGetsPastAnAppThatHangsOrLags() {
        let text: [String: Any] = ["kind": "type", "text": "dana\tgeheim"], keys: [String: Any] = ["kind": "key", "keys": ["d", "tab", "1"]]
        for action in [text, keys] {
            // It hangs from the start, once it was sent the name, or once it was sent the Tab.
            for after in [nil, 0, 48] as [Int64?] {
                for ms in [100.0, 300, 700, 2000, 12_000] {
                    let f = Form(), r = f.r
                    f.order(f.name, f.pass)
                    if after == nil { r.hangsUntil = ms }
                    r.onKey = { if $0 == after || after == 0 && $0 == 2 { r.hangsUntil = r.time + ms } }
                    let a = r.act(action), typed = a["typed"] as? Int ?? 0
                    r.settle()
                    let when = "\(action["kind"]!), hangs \(ms) ms after \(after.map(String.init) ?? "nothing")"
                    check(f.s.text(f.pass) == nil, "\(when): the password field gets nothing")
                    check(["secure", "changed"].contains(a["error"] as? String) && typed == r.posted, "\(when): and robind hears \(a["error"] ?? "nothing") after \(typed)")
                }
            }
        }
        // The same waits let a text go on once the app is back.
        let f = Form()
        f.order(f.name, f.town)
        f.r.onKey = { if $0 == 48 { f.r.hangsUntil = f.r.time + 300 } }
        check(f.r.act(["kind": "type", "text": "Dana\tDelft"])["ok"] as? Bool == true && f.s.text(f.name) == "Dana" && f.s.text(f.town) == "Delft", "300 ms do not end a text")

        // An app that says it at first, then not, and gets to the password field after a second.
        for quick in [true, false] {
            let f = Form(), r = f.r
            f.order(f.name, f.pass)
            r.lag = 1000
            r.onKey = { if $0 == (quick ? 0 : 48) { f.s.says = false } }
            r.onPause = { _ in if r.time > 1000 { f.s.says = true } }
            let a = r.act(["kind": "type", "text": "dana\tgeheim"])
            r.settle()
            check(a["error"] as? String == "changed" && f.s.text(f.pass) == nil, "a focus that is not said any more: \(a)")
        }

        // A line break typed before the Tab is not the Tab.
        let g = Form()
        g.order(g.reason, g.pass)
        g.r.lag = 200
        var a = g.r.act(["kind": "type", "text": "Too dear\nBye\tgeheim"])
        g.r.settle()
        check(a["error"] as? String == "secure" && g.s.text(g.reason) == "Too dear\nBye" && g.s.text(g.pass) == nil, "a page that is 200 ms behind")

        // Nor is one that comes first, and that the page shows long before it gets to the Tab.
        let n = Form()
        n.order(n.reason, n.pass)
        n.r.lag = 200
        n.r.onKey = { if $0 == 36 { n.r.lag = 400 } }
        a = n.r.act(["kind": "type", "text": "\n\tgeheim"])
        n.r.settle()
        check(a["error"] as? String == "secure" && n.s.text(n.reason) == "\n" && n.s.text(n.pass) == nil, "a line break alone before the Tab: \(a)")

        // Four digits send the keyboard to the next field, and the Tab from there to the password.
        for lag in [0.0, 50, 200, 700] {
            let h = Form(), s = h.s
            h.order(h.name, h.town, h.pass)
            h.r.lag = lag
            h.r.onPause = { _ in if s.text(h.name) == "1234", s.focus.map({ CFEqual($0, h.name) }) ?? false { s.focus = h.town } }
            a = h.r.act(["kind": "type", "text": "1234\tgeheim"])
            h.r.settle()
            check(a["ok"] as? Bool == false && s.text(h.pass) == nil, "a field that moves on by itself, \(lag) ms behind")
        }

        // After Return a page that loads has the keyboard before its password field does.
        let p = Form(), s = p.s
        p.order(p.name)
        s.takes[s.key(p.name)] = { _ in s.focus = p.page; return true }
        a = p.r.act(["kind": "type", "text": "dana\ngeheim"])
        check(a["error"] as? String == "changed" && a["typed"] as? Int == 5, "a page is not the next field")
    }

    /// 400 forms, texts, delays and pauses of the app, the same ones at every run.
    static func noFormGivesAPasswordFieldItsText() {
        var seed: UInt64 = 7
        func any(_ n: Int) -> Int { seed = seed &* 6364136223846793005 &+ 1442695040888963407; return Int(seed >> 33) % n }
        var done = 0
        for i in 0..<400 {
            let f = Form(), r = f.r, s = f.s
            var fields = [f.name, f.reason, f.town].filter { _ in any(3) > 0 }
            if fields.isEmpty { fields = [f.town] }
            (s.tabOrder, s.focus) = (fields + [f.pass], fields[0])
            for e in fields where any(4) == 0 { s.change(e) { $0.value = "ab" } }
            let text = (0..<(2 + any(6))).map { _ in ["ab", "Dana ", "\t", "\t", "\n", "a longer part of a text", "x"][any(7)] }.joined()
            r.lag = [0, 0, 20, 90, 200, 450, 600, 1500][any(8)]
            // The app does not take the same time for each key.
            let lag = r.lag, more = [0, 100, 250][any(3)]
            r.onKey = { _ in r.lag = lag + Double(any(3) * more) }
            let from = Double(any(600)), ms = [0.0, 0, 120, 400, 900, 3000][any(6)]
            var hung = false
            r.onPause = { _ in if !hung, r.time >= from { hung = true; r.hangsUntil = r.time + ms } }
            // robind that sends no `expect` gets no `after`, whose questions would count here.
            let a = r.act(["kind": "type", "text": text], expect: nil), took = r.time
            r.settle()
            if a["ok"] as? Bool == true { done += 1 }
            check(s.text(f.pass) == nil, "form \(i), \(lag) ms behind or up to \(2 * more) more, hangs \(ms) ms at \(from): \(text.debugDescription) ends in the password field")
            check(took < 8300 && (a["ok"] as? Bool == true ? text.unicodeScalars.count : a["typed"] as? Int ?? 0) == r.posted, "form \(i): \(took) ms, \(a["typed"] ?? 0) of \(r.posted)")
        }
        check(done > 60, "\(done) texts were typed to their end")
    }

    static func anEditorThatKeepsTheKeyboardGetsAllOfTheText() {
        // One element is the editor of every cell. The page has a password field too.
        for lag in [0.0, 30, 150] {
            for next in ["", "old"] {
                let f = Form(), s = f.s, r = f.r
                var cells: [String] = []
                f.order(f.reason, f.pass)
                r.lag = lag
                s.takes[s.key(f.reason)] = { _ in cells.append(s.text(f.reason) ?? ""); s.change(f.reason) { $0.value = next }; return true }
                // The next cell is selected: what is typed takes the place of what is in it.
                r.onPause = { _ in if next == "old", let t = s.text(f.reason), t.hasPrefix(next), t != next { s.change(f.reason) { $0.value = String(t.dropFirst(3)) } } }
                let a = r.act(["kind": "type", "text": "Name\tTown\tPhone"])
                r.settle()
                check(a["ok"] as? Bool == true && cells == ["Name", "Town"] && s.text(f.reason)?.hasSuffix("Phone") == true, "cells that show '\(next)' next, \(lag) ms behind: \(cells) \(a)")
            }
            // A list whose field is empty again after each Return.
            for action in [["kind": "type", "text": "milk\neggs\nbread\n"], ["kind": "key", "keys": ["5", "return", "6", "return", "7", "return"]]] as [[String: Any]] {
                let f = Form(), s = f.s
                var items = 0
                f.order(f.name)
                f.r.lag = lag
                s.takes[s.key(f.name)] = { _ in items += 1; s.change(f.name) { $0.value = "" }; return true }
                let a = f.r.act(action)
                f.r.settle()
                check(a["ok"] as? Bool == true && items == 3, "three things in a list, \(lag) ms behind: \(items) \(a)")
            }
        }
        // A terminal does nothing with a Tab that completes nothing. What some apps have there has no text at all.
        for (role, value) in [("AXTextArea", "$ "), ("AXTextArea", nil), ("AXGroup", nil)] as [(String, String?)] {
            let r = HandsRig(), s = r.screen, win = s.add("AXWindow", "Shell", CGRect(x: 0, y: 0, width: 800, height: 600)), shell = s.add(role, value: value, in: win)
            s.focus = shell
            s.takes[s.key(shell)] = { _ in true }
            check(r.act(["kind": "type", "text": "ls a\tb\tc"], expect: nil)["ok"] as? Bool == true && r.time < 500, "\(role) \(value ?? "without a text"): \(r.time) ms")
            check(r.act(["kind": "key", "keys": ["l", "return", "x"]])["ok"] as? Bool == true, "\(role): two commands")
            // With a password field in the same window nobody knows whether the Tab is still on its way.
            s.add("AXTextField", "PIN", in: win) { $0.subrole = "AXSecureTextField" }
            check(r.act(["kind": "type", "text": "ls\tb"])["error"] as? String == "changed", "\(role): not beside a password field")
        }
        // The app that never says what has the keyboard: 500 ms for each Tab, and it ends before robind gives up.
        let f = Form(), r = f.r
        f.order(f.name)
        f.s.says = false
        check(r.act(["kind": "type", "text": "a\tb\tc"], expect: nil)["ok"] as? Bool == true && r.time < 1200, "two Tabs, blind: \(r.time) ms")
        let began = r.time, sent = r.posted
        let a = r.act(["kind": "type", "text": String(repeating: "a\t", count: 40)])
        check(a["error"] as? String == "changed" && a["typed"] as? Int == r.posted - sent && r.time - began <= 8000, "forty: \(a["typed"] ?? 0) characters in \(r.time - began) ms")
        // Unless macOS says that a password field is in use.
        r.hands.secureInput = { true }
        check(r.act(["kind": "type", "text": "geheim"])["error"] as? String == "secure", "blind into a password field")
        // It was busy and said nothing, so it is not one of those.
        let g = Form()
        g.order(g.name, g.pass)
        (g.s.says, g.r.lag) = (false, 900)
        g.r.onKey = { if $0 == 48 { g.r.hangsUntil = g.r.time + 700 } }
        check(g.r.act(["kind": "type", "text": "a\tgeheim"])["error"] as? String == "changed", "blind, and busy after the Tab")
    }

    static func whatShowsThatAFieldTookTheKey() {
        let table: [(now: String, was: String, typed: String?, lines: Bool, yes: Bool)] = [
            // Blanks for a Tab, a Tab, a line break. More of what was typed is none of them.
            ("ab    ", "ab", "", true, true), ("ab c", "ab", " c", true, false), ("ab", "a", "b", true, false), ("ab c  ", "ab", " c", true, true), ("a b ", "a b", "a b", true, true),
            ("ab\t cd", "ab cd", "ab", true, true), ("ab\u{a0}", "ab ", "ab ", true, false),
            // The line break was typed before the Tab.
            ("Too dear\nBye", "Too dea", "Too dear\nBye", true, false), ("Too dear\r\nBye\t", "Too dea", "Too dear\nBye", true, true),
            // Emptied, or another text in its place.
            ("", "Name", "Name", false, true), ("Old", "Name", "Name", false, true), ("", "", "Name", false, false), ("", "?!", "?!", false, true),
            // What was there before goes while the first letter arrives.
            ("D", "Dana", "Dana", false, false), ("D", "Old town", "Dana", false, false), ("06", "06 12", "0612", false, false),
            // The app writes it in its own way, or adds to it.
            ("06 1234", "061234", "061234", false, false), ("DANA", "dana", "dana", false, false), ("dana@example.com", "dana", "dana", false, false),
            // Nobody knows what was typed.
            ("", "Name", nil, true, false),
        ]
        for t in table { check(Hands.took(t.now, t.was, t.typed, lines: t.lines) == t.yes, "'\(t.now)' after '\(t.typed ?? "?")' and a key in '\(t.was)'") }

        // A field that groups digits, one that had the same text before, and one that writes a date in its own way.
        for (before, shows) in [("", "06 1234"), ("061234", "061234"), ("", "6-12-34")] {
            let f = Form(), s = f.s
            f.order(f.name, f.town)
            s.change(f.name) { $0.value = before }
            f.r.onPause = { _ in if s.text(f.name) != before { s.change(f.name) { $0.value = shows } } }
            check(f.r.act(["kind": "type", "text": "061234\tDelft"])["ok"] as? Bool == true && s.text(f.town) == "Delft", "'\(shows)' for 061234")
        }
    }

    static func noWaitIsLongerThanItsLimit() {
        // The app hangs for good at one moment. `limit`: from there to the answer.
        func hang(_ action: [String: Any], _ limit: Double, _ what: String, at: @escaping (Form) -> Bool) {
            let f = Form(), r = f.r, s = f.s
            f.order(f.name, f.town)
            let grey = s.add("AXButton", "Save", CGRect(x: 300, y: 100, width: 80, height: 20)) { $0.enabled = false }
            r.look(["e1": grey, "e2": f.name])
            var from: Double?
            r.onPause = { _ in if from == nil, at(f) { from = r.time; r.hangsUntil = .infinity } }
            let a = r.act(action, expect: nil)
            check(a["ok"] as? Bool == false && from != nil && r.time - from! <= limit, "\(what): \(a["error"] ?? "no error") \(r.time - (from ?? 0)) ms after the app hung")
        }
        hang(["kind": "type", "text": "Dana\tDelft"], 760, "text after a Tab") { $0.s.events.contains("key 48") }
        hang(["kind": "type", "text": String(repeating: "abcd", count: 20)], 760, "text") { $0.s.text($0.name)!.count == 32 }
        hang(["kind": "key", "keys": ["tab", "1"]], 760, "keys after a Tab") { $0.s.events.contains("key 48") }
        // The element, and then the front window, are asked for once more.
        hang(["kind": "press", "el": "e1"], 1100, "a grey button") { _ in true }

        // One Tab alone: the answer does not wait for an app that hangs.
        let f = Form(), r = f.r
        f.order(f.name, f.town)
        var asked = 0
        let ask = f.s.onAsk
        f.s.onAsk = { if r.time < r.hangsUntil { asked += 1 }; ask() }
        r.onKey = { _ in r.hangsUntil = .infinity }
        check(r.act(["kind": "key", "keys": ["tab"]])["ok"] as? Bool == true && asked < 10, "\(asked) questions to an app that hangs after a Tab")
    }

    static func noItemOfAnOpenMenuPastesIntoAPasswordField() {
        let f = Form(), r = f.r, s = f.s, bar = s.add("AXMenuBar", nil, CGRect(x: 0, y: 700, width: 800, height: 20))
        s.link(s.app(FakeScreen.app), kAXMenuBarAttribute, bar)
        let away = CGRect(x: 0, y: 740, width: 10, height: 10)
        let edit = s.add("AXMenu", nil, away, in: s.add("AXMenuItem", "Bearbeiten", away, in: bar))
        s.texts[s.key(s.add("AXMenuItem", "Einsetzen", away, in: edit))] = [kAXMenuItemCmdCharAttribute: "V"]
        s.add("AXMenuItem", "Alles kopieren", away, in: edit)
        // The menu that a right click opened.
        let menu = s.add("AXMenu", nil, CGRect(x: 300, y: 300, width: 100, height: 100))
        func item(_ title: String, _ y: CGFloat, _ more: [String: String] = [:]) -> AXUIElement {
            let el = s.add("AXMenuItem", title, CGRect(x: 300, y: y, width: 100, height: 20), in: menu)
            s.texts[s.key(el)] = more
            return el
        }
        let pastes = ["e1": item("Paste", 300), "e2": item("Coller", 320, [kAXMenuItemCmdCharAttribute: "V"]), "e3": item("Incolla", 340, [kAXIdentifierAttribute: "paste:"]), "e4": item("Einsetzen", 360)]
        let other = item("Nachschlagen", 380), button = s.add("AXButton", "Paste", CGRect(x: 500, y: 300, width: 60, height: 20)), grip = s.add("AXImage", "Grip", CGRect(x: 600, y: 300, width: 20, height: 20))
        s.add("AXStaticText", value: "Paste", CGRect(x: 510, y: 300, width: 40, height: 20), in: button)
        r.look(pastes.merging(["e5": button, "e6": other, "e7": grip]) { $1 })
        let all = ["e1", "e2", "e3", "e4", "e5"]
        func refused(_ a: [String: Any], _ why: String) {
            s.events = []
            let error = r.act(a)["error"] as? String
            check(error == "secure" && s.events.isEmpty && s.pressed.isEmpty, "\(why): \(a) \(error ?? "done")")
        }
        s.focus = f.pass
        for id in all {
            refused(["kind": "press", "el": id], "over a password field")
            refused(["kind": "click", "el": id], "over a password field")
        }
        refused(["kind": "click", "x": 520.0, "y": 310.0], "the word on the button")
        refused(["kind": "drag", "from": ["el": "e7"], "to": ["el": "e1"]], "let go over it")
        check(r.act(["kind": "press", "el": "e6"])["ok"] as? Bool == true && s.pressed == ["Nachschlagen"], "another item is pressed there")
        s.pressed = []
        // Return chooses the item that is picked in the open menu.
        s.change(f.pass) { $0.children = [menu] }
        s.lists[s.key(menu)] = [kAXSelectedChildrenAttribute: [pastes["e3"]!]]
        refused(["kind": "key", "keys": ["return"]], "Return on it")
        s.lists[s.key(menu)] = [kAXSelectedChildrenAttribute: [other]]
        check(r.act(["kind": "key", "keys": ["return"]])["ok"] as? Bool == true, "Return on another")
        // The menu itself has the keyboard. Only macOS knows then that a password field is behind it.
        r.hands.secureInput = { true }
        for el in [menu, pastes["e1"]!] {
            s.focus = el
            refused(["kind": "press", "el": "e4"], "the menu has the keyboard")
        }
        r.hands.secureInput = { false }
        s.focus = f.name
        for id in all {
            check(r.act(["kind": "press", "el": id])["ok"] as? Bool == true && r.act(["kind": "click", "el": id])["ok"] as? Bool == true, "\(id) in a plain field")
        }
        check(s.pressed.count == all.count, "each is pressed there")
        // It does not say what has the keyboard, though it did before.
        s.focus = f.pass
        s.pressed = []
        r.hands.post = { _ in }
        s.onPress = { _ in }
        r.onPause = { _ in }
        r.hangsUntil = r.time + 100_000
        check(r.act(["kind": "press", "el": "e1"])["ok"] as? Bool == false && s.pressed.isEmpty, "an app that hangs")
    }

    static func nothingIsPastedIntoAPasswordField() {
        let r = HandsRig(), s = r.screen, bar = s.add("AXMenuBar")
        s.link(s.app(FakeScreen.app), kAXMenuBarAttribute, bar)
        let edit = s.add("AXMenu", in: s.add("AXMenuItem", "Bearbeiten", in: bar))
        s.texts[s.key(s.add("AXMenuItem", "Einsetzen", in: edit))] = [kAXMenuItemCmdCharAttribute: "V"]
        s.add("AXMenuItem", "Paste as Text", in: edit)
        let pass = s.add("AXTextField", "PIN") { $0.subrole = "AXSecureTextField" }, name = s.add("AXTextField", "Name")
        let all: [[String: Any]] = [["kind": "key", "keys": ["cmd+v"]], ["kind": "key", "keys": ["cmd+shift+alt+v"]], ["kind": "menu", "path": ["Bearbeiten", "Einsetzen"]], ["kind": "menu", "path": ["Bearbeiten", "Paste as text"]]]
        s.focus = pass
        for a in all { check(r.act(a)["error"] as? String == "secure" && s.events.isEmpty && s.pressed.isEmpty, "\(a)") }
        s.focus = name
        for a in all { check(r.act(a)["ok"] as? Bool == true, "\(a) in a plain field") }
        check(s.events.count == 2 && s.pressed == ["Einsetzen", "Paste as Text"], "each is done there")
    }

    static func aLongTextIsNotReadAgainAtEveryPart() {
        let r = HandsRig(), s = r.screen, note = s.add("AXTextArea", "Note", value: "")
        s.focus = note
        let text = String(repeating: "abcd efg", count: 200)
        check(r.act(["kind": "type", "text": text])["ok"] as? Bool == true && s.text(note) == text, "a long text")
        check(s.reads[s.key(note), default: 0] < 10, "the whole field is read \(s.reads[s.key(note), default: 0]) times for 100 parts")
        let before = s.reads[s.key(note), default: 0]
        r.act(["kind": "key", "keys": Array(repeating: "down", count: 50)])
        check(s.reads[s.key(note), default: 0] - before < 10, "and \(s.reads[s.key(note), default: 0] - before) times for 50 arrows")
    }

    static func aButtonThatWakesUpAsAnotherOneIsLeftAlone() {
        let r = HandsRig(), s = r.screen, next = s.add("AXButton", "Next")
        r.look(["e1": next])
        r.onPause = { n in if n == 5 { s.change(next) { $0.title = "Pay"; $0.enabled = true } } }
        for kind in ["press", "click", "move"] {
            s.change(next) { $0.title = "Next"; $0.enabled = false }
            check(r.act(["kind": kind, "el": "e1"], expect: ["role": "AXButton", "label": "Next"])["error"] as? String == "changed" && s.pressed.isEmpty && s.events.isEmpty, "\(kind): it was judged as Next, and says Pay now")
        }
        // The pointer glides to it, and meanwhile it turns.
        let bin = s.add("AXGroup", "Bin", CGRect(x: 600, y: 300, width: 40, height: 40))
        r.look(["e1": next, "e2": bin])
        s.change(next) { $0.title = "Next"; $0.enabled = true }
        r.hands.pointer = { .zero }
        r.hands.pointerSpeed = .fast
        r.act(["kind": "drag", "from": ["el": "e1"], "to": ["el": "e2"]], expect: ["role": "AXButton", "label": "Next"])
        check(!s.events.contains { $0.contains("down") }, "nor is it dragged")
    }

    static func whatIsHalfInSightIsUsedWhereItShows() {
        let r = HandsRig(), s = r.screen, win = s.add("AXWindow", "Letters", CGRect(x: 0, y: 0, width: 800, height: 600))
        let list = s.add("AXScrollArea", nil, CGRect(x: 0, y: 100, width: 800, height: 400), in: win)
        // Only its first 20 points of 200 show in the list.
        let row = s.add("AXRow", "Report", CGRect(x: 0, y: 480, width: 400, height: 200), in: list)
        // The window is half out of the display.
        let wide = s.add("AXWindow", "Wide", CGRect(x: 1300, y: 0, width: 1000, height: 90)), bar = s.add("AXGroup", "Bar", CGRect(x: 1340, y: 10, width: 900, height: 40), in: wide)
        r.look(["e1": row, "e2": bar])
        for (id, at) in [("e1", "200,490"), ("e2", "1390,30")] {
            s.events = []
            check(r.act(["kind": "press", "el": id])["ok"] as? Bool == true, "\(id): pressed")
            check(r.act(["kind": "click", "el": id])["ok"] as? Bool == true && s.events.contains("left down \(at) x1"), "\(id): clicked where it shows: \(s.events)")
        }
        s.events = []
        check(r.act(["kind": "click", "el": "e1", "x": 10.0, "y": 485.0])["ok"] as? Bool == true && s.events.contains("left down 10,485 x1"), "a point on the part that shows")
        s.events = []
        check(r.act(["kind": "click", "el": "e1", "x": 10.0, "y": 550.0])["error"] as? String == "off_screen" && s.events.isEmpty, "a point on the hidden part")
    }

    static func aKeyAfterTabStaysWithTheReportedField() {
        let r = HandsRig(), s = r.screen
        let first = s.add("AXButton", "Find")
        let field = s.add("AXSearchField", "Search"), other = s.add("AXSearchField", "Search")
        var w = AXWalk()
        w.pid = r.front
        w.rows = [ListedElement(el: first, role: "AXButton", label: "Find", focused: true)]
        let snap = ElementStore.shared.replace(w, task: "h1").snapshot
        defer { r.hands.daemonGone() }
        s.focus = first
        r.onPause = { i in if i == 2 { s.focus = field } }
        let tab = r.act(["kind": "key", "keys": "tab"], snapshot: snap)
        let look = tab["after"] as? [String: Any], dest = look?["focus"] as? [String: Any]
        check(dest?["label"] as? String == "Search" && dest?["id"] as? String == nil, "Tab reached an unlisted search field")
        let key: [String: Any] = ["kind": "key", "keys": "return", "into": "focus"]
        check(r.act(key, id: "h1.2", snapshot: snap)["ok"] as? Bool == true && r.posted == 2, "Return goes to the same field")
        s.focus = other
        check(r.act(key, id: "h1.3", snapshot: snap)["error"] as? String == "changed" && r.posted == 2, "a different field with the same name gets no key")
    }

    static func theAnswerWaitsForTheNewFocus() {
        let r = HandsRig(), s = r.screen
        let no = s.add("AXButton", "Cancel"), yes = s.add("AXButton", "Delete", CGRect(x: 300, y: 100, width: 80, height: 20))
        func focus(_ key: String) -> Any? {
            s.focus = no
            return (r.act(["kind": "key", "keys": [key]])["after"] as? [String: Any])?["focus"]
        }
        for key in ["tab", "shift+tab", "right", "esc"] {
            r.onPause = { n in if n == 8 { s.focus = yes } }
            check((focus(key) as? [String: Any])?["label"] as? String == "Delete", "\(key): the button that has the keyboard 80 ms later")
            r.onPause = { _ in }
            check(focus(key) is NSNull, "\(key): not said when nothing moved")
        }
        check((focus("home") as? [String: Any])?["label"] as? String == "Cancel", "another key leaves it where it is")
    }

    static func aNewRobindGetsNothingOfTheOldOne() {
        let r = HandsRig(), s = r.screen, note = s.add("AXTextField", "Note", value: "old")
        r.look(["e1": note])
        check(r.act(["kind": "set_value", "el": "e1", "text": ""])["undo"] as? Bool == true, "the old robind could undo")
        s.focus = note
        r.onPause = { n in if n == 2 { r.hands.daemonGone() } }
        let text = String(repeating: "abcd", count: 20)
        r.hands.handle(sent(["type": "act", "id": "h1.2", "task": "h1", "step": 2, "action": ["kind": "type", "text": text], "expect": [:]]))
        check(within { s.text(note)?.count == 32 }, "it was typing")
        // The same id as the one that was running.
        r.onPause = { _ in }
        check(r.act(["kind": "wait", "ms": 500], id: "h1.2")["ok"] as? Bool == true && r.answers.count == 1, "the new one hears only of its own action")
        check(s.text(note)?.count == 32, "and the typing ended with the connection")
        check(r.act(["kind": "press", "el": "e1"])["error"] as? String == "unknown element" && s.pressed.isEmpty, "an id of the old one names nothing")
        check(r.act(["kind": "undo", "step": 1])["error"] as? String == "cannot_undo" && s.text(note)?.count == 32, "nor can its step be undone")
    }
}
