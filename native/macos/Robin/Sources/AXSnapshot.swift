import AppKit
import ApplicationServices

/// One element of the latest snapshot, kept so `act` can address it by id.
struct AXEntry {
    let el: AXUIElement
    let role: String
    let secure: Bool
    let frame: CGRect
    /// As the daemon got it.
    var label = ""
}

/// One row of the list that robind gets.
struct ListedElement: @unchecked Sendable {
    var el: AXUIElement
    var role = "", label = ""
    var frame = CGRect.zero
    var enabled = true, focused = false, selected = false, secure = false
    /// Of a text field, never of a secure one.
    var value: String?
    var state: String?
    var layer = Layer.window
    /// The text of the dialog it is in.
    var dialog: String?

    var entry: AXEntry { AXEntry(el: el, role: role, secure: secure, frame: frame, label: label) }

    func json(_ id: String) -> [String: Any] {
        var m: [String: Any] = [
            "id": id, "role": role, "label": label, "enabled": enabled, "focused": focused,
            "frame": ["x": frame.minX.rounded(), "y": frame.minY.rounded(), "w": frame.width.rounded(), "h": frame.height.rounded()],
        ]
        if secure { m["secure"] = true }
        if let value {
            m["value"] = String(value.prefix(200))
            m["value_len"] = value.utf16.count  // the whole length: typing past the cut still shows
        }
        if selected { m["selected"] = true }
        if let state { m["state"] = state }
        if layer != .window { m["layer"] = layer.rawValue }
        if let dialog { m["dialog"] = dialog }
        return m
    }

    /// Tells two states of the element apart. `focus`: whether the keyboard counts.
    func digest(focus: Bool = true) -> UInt64 {
        var h = Fnv()
        for t in [role, label, value ?? "", state ?? "", layer.rawValue, dialog ?? ""] { h.add(t) }
        h.add([enabled, selected, focus && focused].map { $0 ? "1" : "0" }.joined())
        return h.value
    }
}

/// FNV-1a: the same words give the same number, also after a restart.
struct Fnv {
    private(set) var value: UInt64 = 0xcbf2_9ce4_8422_2325
    mutating func add(_ s: String) {
        for b in s.utf8 { value = (value ^ UInt64(b)) &* 0x100_0000_01b3 }
        value = (value ^ 0x1f) &* 0x100_0000_01b3
    }
}

/// Result of one walk.
struct AXWalk: @unchecked Sendable {
    var rows: [ListedElement] = []
    /// There was more than the list holds, or than the walk had time for, or some beside a button are nested too deep or
    /// too many to read.
    var cut = false
    /// The titles in the menu bar.
    var menus: [String] = []
    var ms = 0
    var trusted = true
    /// Why the walk read nothing (`no_app`, `no_window`, `off_display`), for the log.
    var empty: String?
    /// The front window's title (at most 120 characters).
    var title: String?
    /// The front window's document (`AXDocument`, a file URL) when the app exposes one: a code lesson opens files only
    /// in its folder.
    var document: String?
    /// The front window's frame (global points): a chat's sidebar is read only inside its left part.
    var frame: CGRect?
    /// The process it read.
    var pid: pid_t?
    /// The role of the focused element, which `rows` may lack (a web page, a field of one point).
    var focusedRole: String?
    /// Only the destination of keys and text. This id never names a row.
    static let focusId = "focus"
    var unlistedFocus: AXEntry?

    /// Of role, label, value and state of all rows. `except`: a field that Robin typed into. Its text does not count
    /// then, and neither does where the keyboard is, which came along.
    func hash(except own: AXUIElement? = nil) -> String {
        var h = Fnv()
        for r in rows where own.map({ !CFEqual($0, r.el) }) ?? true { h.add(String(r.digest(focus: own == nil), radix: 16)) }
        return String(h.value, radix: 16)
    }
}

/// The elements that `act` names, by the ids robind got for them.
@MainActor
final class ElementStore {
    static let shared = ElementStore()

    /// The looks of one task. The same control keeps its id, and an id is never given to another one.
    private final class Known {
        var snapshot = ""
        var entries: [String: AXEntry] = [:]
        var last = AXWalk()
        var ids: [AXKey: (id: String, role: String)] = [:]
        var previous: [(id: String, row: ListedElement)] = []
        var count = 0
        /// The process its elements are from.
        var pid: pid_t?
    }
    private var tasks: [(name: String, known: Known)] = []
    /// The latest look without a task.
    private let plain = Known()
    private var latest: Known

    init() { latest = plain }

    private func known(_ task: String?) -> Known? { task.flatMap { t in tasks.first { $0.name == t }?.known } }

    /// Keeps the elements of a look, and returns what `screen` says of them.
    func replace(_ w: AXWalk, task: String? = nil) -> (snapshot: String, elements: [[String: Any]]) {
        let k: Known
        if let task {
            k = known(task) ?? {
                let new = Known()
                tasks = tasks.suffix(3) + [(task, new)]
                return new
            }()
        } else {
            k = plain
            (k.count, k.ids, k.previous) = (0, [:], [])
        }
        latest = k
        let names = ids(w.rows, k)
        k.snapshot = "s\(Int(nowMs()))"
        k.last = w
        k.pid = w.pid
        k.entries = Dictionary(uniqueKeysWithValues: zip(names, w.rows.map(\.entry)))
        k.previous = Array(zip(names, w.rows)).map { ($0, $1) }
        // Only a very long task gets here. Its older controls would get a new id.
        if k.ids.count > 5000 { k.ids = [:] }
        for (id, r) in k.previous { k.ids[AXKey(r.el)] = (id, r.role) }
        return (k.snapshot, k.previous.map { $0.row.json($0.id) })
    }

    /// The same accessibility object first. An app that builds its controls anew gets the id by role, label and place.
    private func ids(_ rows: [ListedElement], _ k: Known) -> [String] {
        var taken = Set<String>()
        // Some apps list an element twice.
        var out = rows.map { r in k.ids[AXKey(r.el)].flatMap { $0.role == r.role && taken.insert($0.id).inserted ? $0.id : nil } }
        for (i, r) in rows.enumerated() where out[i] == nil {
            func away(_ o: ListedElement) -> CGFloat { hypot(o.frame.midX - r.frame.midX, o.frame.midY - r.frame.midY) }
            let same = k.previous.filter { !taken.contains($0.id) && $0.row.role == r.role && $0.row.label == r.label && away($0.row) < 24 }
            if let best = same.min(by: { away($0.row) < away($1.row) }) {
                out[i] = best.id
            } else {
                k.count += 1
                out[i] = "e\(k.count)"
            }
            taken.insert(out[i]!)
        }
        return out.map { $0! }
    }

    /// The next robind counts its tasks from the start again.
    func forget() {
        tasks = []
        (plain.snapshot, plain.entries, plain.last, plain.ids, plain.previous, plain.count, plain.pid) = ("", [:], AXWalk(), [:], [], 0, nil)
        latest = plain
    }

    /// `task`: whose look it was. nil, or a task without a look: the latest one.
    func entry(_ id: String, task: String? = nil) -> AXEntry? { (known(task) ?? latest).entries[id] }
    func unlistedFocus(task: String?) -> AXEntry? { (known(task) ?? latest).last.unlistedFocus }
    /// Tab can land on an unlisted field. Keep its identity only for the task and snapshot that received this result.
    func updateFocus(_ field: AXEntry?, pid: pid_t, task: String?, snapshot: String?) {
        guard let key = known(task), key.pid == pid, key.snapshot == snapshot else { return }
        key.last.unlistedFocus = field
    }
    func snapshot(task: String? = nil) -> String { (known(task) ?? latest).snapshot }
    /// The process the elements of a look are from.
    func pid(task: String? = nil) -> pid_t? { (known(task) ?? latest).pid }
    /// The id of a control in the last look. nil: it was not listed.
    func id(of el: AXUIElement, task: String? = nil) -> String? { (known(task) ?? latest).entries.first { CFEqual($0.value.el, el) }?.key }
    /// The last look of a task.
    func last(task: String) -> AXWalk? { known(task)?.last }
}

/// What one accessibility object says about itself, read in one call.
struct AXNode {
    var role = "", subrole = ""
    var title: String?, desc: String?, placeholder: String?, help: String?, value: String?
    /// The value of a switch or a slider.
    var number: Double?
    var frame: CGRect?
    var enabled = true, focused = false, selected = false
    var children: [AXUIElement] = []

    var secure: Bool { role == "AXSecureTextField" || subrole == "AXSecureTextField" }
}

/// An accessibility object that can be looked up: the same when macOS says that two are the same control.
struct AXKey: Hashable, @unchecked Sendable {
    let el: AXUIElement
    init(_ el: AXUIElement) { self.el = el }
    static func == (a: AXKey, b: AXKey) -> Bool { CFEqual(a.el, b.el) }
    func hash(into h: inout Hasher) { h.combine(CFHash(el)) }
}

/// What an app says about the keyboard.
enum KeyFocus: @unchecked Sendable {
    case at(AXUIElement)
    /// It answered that nothing has it, or does not talk about its controls at all.
    case nobody
    /// It did not answer in time: a password field may have it.
    case silent

    var element: AXUIElement? { if case .at(let el) = self { el } else { nil } }
    var isNobody: Bool { if case .nobody = self { true } else { false } }
}

/// Every accessibility call of the hands and the reading goes through here, so the tests can bring a screen of their own.
protocol AXAccess: Sendable {
    func node(_ el: AXUIElement) -> AXNode?
    func element(_ el: AXUIElement, _ attr: String) -> AXUIElement?
    func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement]
    func string(_ el: AXUIElement, _ attr: String) -> String?
    /// What it is and whether it is for a password, in one question. nil: no answer.
    func kind(_ el: AXUIElement) -> (role: String, secure: Bool)?
    func pid(_ el: AXUIElement) -> pid_t
    func app(_ pid: pid_t) -> AXUIElement
    /// What has the keyboard. `pid`: the app in front, asked when macOS as a whole does not say.
    func keyboard(_ pid: pid_t?) -> KeyFocus
    func at(_ p: CGPoint) -> AXUIElement?
    func press(_ el: AXUIElement) -> AXError
    func set(_ el: AXUIElement, _ attr: String, _ v: CFTypeRef) -> AXError
    func canSet(_ el: AXUIElement, _ attr: String) -> Bool
}

extension AXAccess {
    func focused(_ pid: pid_t?) -> AXUIElement? { keyboard(pid).element }
}

/// The screen of this Mac.
struct MacAX: AXAccess {
    /// How long a read waits for an app that is busy.
    var wait: Float = 0.25

    private func ready(_ el: AXUIElement, _ s: Float? = nil) -> AXUIElement { AXUIElementSetMessagingTimeout(el, s ?? wait); return el }

    func node(_ el: AXUIElement) -> AXNode? { AXSnapshot.fetch(ready(el)) }
    func element(_ el: AXUIElement, _ attr: String) -> AXUIElement? { AXu.element(ready(el), attr) }
    func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement] {
        var v: CFTypeRef?
        guard AXUIElementCopyAttributeValue(ready(el), attr as CFString, &v) == .success, let list = v as? [AnyObject] else { return [] }
        return list.filter { CFGetTypeID($0) == AXUIElementGetTypeID() }.map { $0 as! AXUIElement }
    }
    func string(_ el: AXUIElement, _ attr: String) -> String? { AXu.string(ready(el), attr) }
    func pid(_ el: AXUIElement) -> pid_t { var p: pid_t = 0; AXUIElementGetPid(el, &p); return p }
    func app(_ pid: pid_t) -> AXUIElement { ready(AXUIElementCreateApplication(pid)) }
    func kind(_ el: AXUIElement) -> (role: String, secure: Bool)? {
        var raw: CFArray?
        guard AXUIElementCopyMultipleAttributeValues(ready(el), [kAXRoleAttribute, kAXSubroleAttribute] as CFArray, AXCopyMultipleAttributeOptions(rawValue: 0), &raw) == .success,
              let v = raw as? [AnyObject], v.count == 2, let role = v[0] as? String else { return nil }
        // A subrole that did not come in time is not the same as none.
        var e = AXError.success
        if CFGetTypeID(v[1]) == AXValueGetTypeID(), AXValueGetValue(v[1] as! AXValue, .axError, &e), e == .cannotComplete { return nil }
        return (role, [role, v[1] as? String].contains("AXSecureTextField"))
    }
    func keyboard(_ pid: pid_t?) -> KeyFocus {
        for el in [AXUIElementCreateSystemWide()] + (pid.map { [app($0)] } ?? []) {
            let t = CFAbsoluteTimeGetCurrent()
            var v: CFTypeRef?
            let r = AXUIElementCopyAttributeValue(ready(el), kAXFocusedUIElementAttribute as CFString, &v)
            if r == .success, let v, CFGetTypeID(v) == AXUIElementGetTypeID() { return .at(v as! AXUIElement) }
            // The same error at once comes from an app that says nothing of its controls. A busy one is not asked twice.
            if r == .cannotComplete, CFAbsoluteTimeGetCurrent() - t > Double(wait) * 0.8 { return .silent }
        }
        return .nobody
    }
    func at(_ p: CGPoint) -> AXUIElement? {
        var hit: AXUIElement?
        return AXUIElementCopyElementAtPosition(ready(AXUIElementCreateSystemWide()), Float(p.x), Float(p.y), &hit) == .success ? hit : nil
    }
    /// A press that opens a dialog or does slow work answers late.
    func press(_ el: AXUIElement) -> AXError { AXUIElementPerformAction(ready(el, 3), kAXPressAction as CFString) }
    func set(_ el: AXUIElement, _ attr: String, _ v: CFTypeRef) -> AXError { AXUIElementSetAttributeValue(ready(el, 1), attr as CFString, v) }
    func canSet(_ el: AXUIElement, _ attr: String) -> Bool {
        var b: DarwinBoolean = false
        return AXUIElementIsAttributeSettable(ready(el), attr as CFString, &b) == .success && b.boolValue
    }
}

/// Small Accessibility helpers, usable off the main thread.
enum AXu {
    nonisolated static func element(_ el: AXUIElement, _ attr: String) -> AXUIElement? {
        var v: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &v) == .success, let v,
              CFGetTypeID(v) == AXUIElementGetTypeID() else { return nil }
        return (v as! AXUIElement)
    }

    nonisolated static func string(_ el: AXUIElement, _ attr: String) -> String? {
        var v: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &v) == .success else { return nil }
        return v as? String
    }

    nonisolated static func frame(_ el: AXUIElement) -> CGRect? {
        var pos: CFTypeRef?, size: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, kAXPositionAttribute as CFString, &pos) == .success,
              AXUIElementCopyAttributeValue(el, kAXSizeAttribute as CFString, &size) == .success,
              let pv = pos, let sv = size,
              CFGetTypeID(pv) == AXValueGetTypeID(), CFGetTypeID(sv) == AXValueGetTypeID() else { return nil }
        var p = CGPoint.zero, s = CGSize.zero
        guard AXValueGetValue(pv as! AXValue, .cgPoint, &p), AXValueGetValue(sv as! AXValue, .cgSize, &s) else { return nil }
        return CGRect(origin: p, size: s)
    }

    nonisolated static func isSecure(_ el: AXUIElement) -> Bool {
        string(el, kAXRoleAttribute) == "AXSecureTextField" || string(el, kAXSubroleAttribute) == "AXSecureTextField"
    }
}

/// Reads the front app's controls. Frames are global points, top-left origin, the space the ink uses.
enum AXSnapshot {
    nonisolated static let budget: CFAbsoluteTime = 0.150
    nonisolated static let maxDepth = 40
    nonisolated static let maxNodes = 6000

    /// How much one look reads.
    enum Reach: Sendable {
        /// The window with the keyboard and what is in it.
        case window
        /// Also an open menu, the app's other dialogs and the window behind a dialog.
        case app
        /// Also the titles in the menu bar, and more rows: robind's older looks take 200.
        case task

        var rows: Int { self == .task ? 300 : 200 }
        /// Rows that are kept for text. An older robind is not told that rows are missing: there the controls come first.
        var texts: Int { self == .task ? rows / 3 : 0 }
    }

    nonisolated(unsafe) private static var checkedPids = Set<pid_t>()
    private static let lock = NSLock()

    nonisolated(unsafe) private static let attrNames: [CFString] = [
        kAXRoleAttribute, kAXSubroleAttribute, kAXTitleAttribute, kAXDescriptionAttribute, kAXPlaceholderValueAttribute,
        kAXHelpAttribute, kAXValueAttribute, kAXPositionAttribute, kAXSizeAttribute, kAXEnabledAttribute,
        kAXFocusedAttribute, kAXChildrenAttribute, kAXSelectedAttribute,
    ].map { $0 as CFString }

    /// Actionable roles first, in the order HANDS.md 1.6 lists them; static text last.
    fileprivate nonisolated static func rank(_ role: String) -> Int? {
        switch role {
        case "AXButton", "AXMenuButton": return 0
        case "AXTextField", "AXTextArea", "AXComboBox", "AXSecureTextField": return 1
        case "AXSearchField": return 2
        case "AXCheckBox", "AXSwitch": return 3
        case "AXRadioButton": return 4
        case "AXPopUpButton": return 5
        case "AXMenuItem": return 6
        case "AXLink": return 7
        case "AXTab": return 8
        case "AXRow", "AXCell": return 9
        case "AXSlider", "AXIncrementor", "AXDisclosureTriangle", "AXSegmentedControl": return 10
        case "AXMenuBarItem": return 11
        case "AXStaticText": return 12
        default: return nil
        }
    }

    /// Controls whose children are not walked (their label is read from a child text instead).
    fileprivate nonisolated static let leaves: Set<String> = [
        "AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXSwitch", "AXRadioButton", "AXLink", "AXTab",
        "AXMenuItem", "AXStaticText", "AXImage", "AXTextField", "AXTextArea", "AXSecureTextField", "AXSearchField",
        "AXComboBox", "AXSlider", "AXScrollBar", "AXIncrementor", "AXDisclosureTriangle",
    ]
    nonisolated static let textRoles: Set<String> = ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"]
    private nonisolated static let labelFromChild: Set<String> = [
        "AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXSwitch", "AXRadioButton", "AXLink", "AXTab",
        "AXMenuItem", "AXMenuBarItem", "AXRow", "AXCell",
    ]

    nonisolated static func fetch(_ el: AXUIElement) -> AXNode? {
        var raw: CFArray?
        guard AXUIElementCopyMultipleAttributeValues(el, attrNames as CFArray, AXCopyMultipleAttributeOptions(rawValue: 0), &raw) == .success,
              let arr = raw as? [AnyObject], arr.count == attrNames.count else { return nil }
        var a = AXNode()
        a.role = arr[0] as? String ?? ""
        a.subrole = arr[1] as? String ?? ""
        a.title = arr[2] as? String
        a.desc = arr[3] as? String
        a.placeholder = arr[4] as? String
        a.help = arr[5] as? String
        a.value = arr[6] as? String
        a.number = (arr[6] as? NSNumber)?.doubleValue
        if CFGetTypeID(arr[7]) == AXValueGetTypeID(), CFGetTypeID(arr[8]) == AXValueGetTypeID() {
            var p = CGPoint.zero, s = CGSize.zero
            if AXValueGetValue(arr[7] as! AXValue, .cgPoint, &p), AXValueGetValue(arr[8] as! AXValue, .cgSize, &s) {
                a.frame = CGRect(origin: p, size: s)
            }
        }
        a.enabled = (arr[9] as? NSNumber)?.boolValue ?? true
        a.focused = (arr[10] as? NSNumber)?.boolValue ?? false
        a.selected = (arr[12] as? NSNumber)?.boolValue ?? false
        if let kids = arr[11] as? [AnyObject] {
            a.children = kids.filter { CFGetTypeID($0) == AXUIElementGetTypeID() }.map { $0 as! AXUIElement }
        }
        return a
    }

    private nonisolated static func childText(_ kids: [AXUIElement], _ ax: any AXAccess, depth: Int, until: CFAbsoluteTime) -> String? {
        for c in kids.prefix(5) {
            if CFAbsoluteTimeGetCurrent() > until { return nil }
            guard let a = ax.node(c) else { continue }
            if a.role == "AXStaticText" {
                if let v = [a.value, a.title, a.desc].compactMap({ $0 }).first(where: { !$0.isEmpty }) { return v }
            } else if depth > 0, let t = childText(a.children, ax, depth: depth - 1, until: until) { return t }
        }
        return nil
    }

    /// How the list names an element, at most 80 characters.
    nonisolated static func label(_ a: AXNode, _ ax: any AXAccess, until: CFAbsoluteTime = .infinity) -> String {
        var label = [a.title, a.desc, a.placeholder, a.help].compactMap { $0 }
            .first(where: { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) ?? ""
        if a.role == "AXStaticText" { label = a.value ?? label }
        if label.isEmpty, labelFromChild.contains(a.role) { label = childText(a.children, ax, depth: 2, until: until) ?? "" }
        return String(label.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
    }

    nonisolated static func role(_ a: AXNode) -> String { a.secure ? "AXSecureTextField" : a.role }

    /// What an element of this kind opens on top of a window. nil: nothing, it is a part like any other. A web page's
    /// dialogs say so in their subrole.
    nonisolated static func layer(_ a: AXNode) -> Layer? {
        switch (a.role, a.subrole) {
        case ("AXMenu", _): .menu
        case ("AXSheet", _): .sheet
        case ("AXPopover", _): .popover
        case (_, "AXDialog"), (_, "AXSystemDialog"), (_, "AXApplicationDialog"), (_, "AXApplicationAlertDialog"): .dialog
        default: nil
        }
    }

    /// The text of a dialog, at most 200 characters: what its buttons are an answer to.
    nonisolated static func text(of dialog: AXNode, _ ax: any AXAccess, until: CFAbsoluteTime) -> String {
        var parts: [String] = [], left = 80
        func add(_ kids: [AXUIElement], _ depth: Int) {
            for c in kids.prefix(40) where left > 0 && CFAbsoluteTimeGetCurrent() < until {
                left -= 1
                guard let a = ax.node(c) else { continue }
                if a.role == "AXStaticText" { if let t = a.value ?? a.title { parts.append(t) } }
                else if depth > 0, !leaves.contains(a.role) { add(a.children, depth - 1) }
            }
        }
        add(dialog.children, 6)
        return joined(parts)
    }

    fileprivate nonisolated static func joined(_ parts: [String]) -> String {
        String(parts.flatMap { $0.split(whereSeparator: \.isWhitespace) }.joined(separator: " ").prefix(200))
    }

    /// Whether two labels are of the same control. A time in one ("Pause, 0:42") runs on.
    nonisolated static func sameLabel(_ a: String, _ b: String) -> Bool {
        func still(_ s: String) -> String { s.replacingOccurrences(of: #"\d+(:\d\d)+"#, with: "0:00", options: .regularExpression) }
        return a == b || still(a) == still(b)
    }

    /// Chromium and Electron apps build their tree only when asked.
    private nonisolated static func prepare(_ app: AXUIElement, pid: pid_t) -> Bool {
        lock.lock()
        let seen = checkedPids.contains(pid)
        checkedPids.insert(pid)
        lock.unlock()
        if seen { return false }
        guard let url = NSRunningApplication(processIdentifier: pid)?.bundleURL else { return false }
        let fw = url.appendingPathComponent("Contents/Frameworks")
        let names = ((try? FileManager.default.contentsOfDirectory(atPath: fw.path)) ?? []).map { $0.lowercased() }
        let hints = ["electron", "chrom", "brave", "edge framework", "vivaldi", "opera", "cef"]
        guard names.contains(where: { n in hints.contains { n.contains($0) } }) else { return false }
        AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        return true
    }

    private nonisolated static func window(_ app: AXUIElement, _ ax: any AXAccess) -> AXUIElement? {
        ax.element(app, kAXFocusedWindowAttribute) ?? ax.element(app, kAXMainWindowAttribute) ?? ax.elements(app, kAXWindowsAttribute).first
    }

    /// What a switch, a pop-up, a slider or a menu item says of itself.
    fileprivate nonisolated static func state(_ a: AXNode, _ el: AXUIElement, _ ax: any AXAccess) -> String? {
        switch a.role {
        case "AXCheckBox", "AXRadioButton", "AXSwitch", "AXDisclosureTriangle":
            return a.number.map { $0 == 0 ? "off" : $0 == 1 ? "on" : "mixed" }
        case "AXPopUpButton":
            return a.value.map { String($0.prefix(80)) }
        case "AXSlider", "AXIncrementor":
            return a.number.map { String(format: "%g", ($0 * 100).rounded() / 100) }
        case "AXMenuItem":
            return ax.string(el, kAXMenuItemMarkCharAttribute).flatMap { $0.isEmpty ? nil : $0 == "-" ? "mixed" : "on" }
        default:
            return nil
        }
    }

    /// Starts the walk off the main thread so it overlaps the screen capture.
    static func start(display: CGRect, pid: pid_t?, reach: Reach) -> Task<AXWalk, Never> {
        Task.detached(priority: .userInitiated) { walk(display: display, pid: pid, reach: reach) }
    }

    /// `budget` holds for all of it: an app that is asked for the last time just before can take 50 ms more.
    nonisolated static func walk(display: CGRect, pid: pid_t?, reach: Reach, ax screen: any AXAccess = MacAX(wait: 0.05), trusted: Bool = AXIsProcessTrusted(),
                                 windows: () -> [ScreenWindow] = { ScreenWindow.all() }, clock: @escaping () -> CFAbsoluteTime = CFAbsoluteTimeGetCurrent) -> AXWalk {
        let t0 = clock(), ax = Timed(screen) { clock() - t0 > budget }
        var out = AXWalk()
        guard trusted else { out.trusted = false; return out }
        guard let pid, pid != getpid() else { out.empty = "no_app"; return out }
        out.pid = pid
        let app = ax.app(pid)
        if prepare(app, pid: pid) { Thread.sleep(forTimeInterval: 0.04) }
        let win = window(app, ax)
        if let win {
            out.title = ax.string(win, kAXTitleAttribute).map { String($0.prefix(120)) }
            out.document = ax.string(win, kAXDocumentAttribute).flatMap { $0.hasPrefix("file://") ? String($0.prefix(1024)) : nil }
            out.frame = ax.node(win)?.frame
        } else if reach == .window {
            out.empty = "no_window"
            return out
        }
        let w = Walker(display: display, reach: reach, ax: ax, soon: { clock() - t0 > budget / 3 })
        // An open menu is a window of its own. Asking the app for one means asking each title in its menu bar.
        w.read(app, win, menuOpen: reach != .window && windows().contains { $0.layer == Int(CGWindowLevelForKey(.popUpMenuWindow)) })
        if win == nil && w.found.isEmpty { (out.empty, out.cut) = ("no_window", ax.refused); return out }
        if let f = out.frame, w.found.isEmpty, display.intersection(f).width <= 1 || display.intersection(f).height <= 1 { out.empty = "off_display"; return out }
        (out.rows, out.cut) = w.list()
        out.menus = w.menus
        out.focusedRole = w.focusedRole
        if !out.rows.contains(where: { $0.focused }) { out.unlistedFocus = w.focusEntry() }
        out.ms = Int((clock() - t0) * 1000)
        return out
    }

    /// Asks an app nothing more once the time is up.
    private final class Timed: AXAccess, @unchecked Sendable {
        let screen: any AXAccess, late: () -> Bool
        /// Something was not asked for.
        private(set) var refused = false
        init(_ screen: any AXAccess, late: @escaping () -> Bool) { (self.screen, self.late) = (screen, late) }

        private func ask<T>(_ none: T, _ f: () -> T) -> T {
            if late() { refused = true; return none }
            return f()
        }
        func node(_ el: AXUIElement) -> AXNode? { ask(nil) { screen.node(el) } }
        func element(_ el: AXUIElement, _ attr: String) -> AXUIElement? { ask(nil) { screen.element(el, attr) } }
        func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement] { ask([]) { screen.elements(el, attr) } }
        func string(_ el: AXUIElement, _ attr: String) -> String? { ask(nil) { screen.string(el, attr) } }
        func kind(_ el: AXUIElement) -> (role: String, secure: Bool)? { ask(nil) { screen.kind(el) } }
        func keyboard(_ pid: pid_t?) -> KeyFocus { ask(.silent) { screen.keyboard(pid) } }
        func at(_ p: CGPoint) -> AXUIElement? { ask(nil) { screen.at(p) } }
        func pid(_ el: AXUIElement) -> pid_t { screen.pid(el) }
        func app(_ pid: pid_t) -> AXUIElement { screen.app(pid) }
        func press(_ el: AXUIElement) -> AXError { screen.press(el) }
        func set(_ el: AXUIElement, _ attr: String, _ v: CFTypeRef) -> AXError { screen.set(el, attr, v) }
        func canSet(_ el: AXUIElement, _ attr: String) -> Bool { screen.canSet(el, attr) }
    }

    /// One walk. The parts are read in the order they matter: when the time is up, the ones behind are missing.
    private final class Walker {
        enum Part: Int { case menu, dialog, window, other, bar }
        /// The dialog or menu that is being read.
        final class Place {
            let part: Part
            let layer: Layer
            var text: [String] = []
            init(_ part: Part, _ layer: Layer) { (self.part, self.layer) = (part, layer) }
            var dialog: String? { [.window, .menu, .menubar].contains(layer) || text.isEmpty ? nil : AXSnapshot.joined(text) }
        }
        struct Found {
            var row: ListedElement
            let place: Place
            let rank: Int
        }

        let display: CGRect, reach: Reach, ax: Timed
        /// A third of the time is gone: enough for finding out what lies on top.
        let soon: () -> Bool
        var found: [Found] = []
        var menus: [String] = []
        private var nodes = 0
        /// The walk did not get everywhere: no time or room for it.
        private var short = false
        /// Where it left children out (too many, or too deep), by the frame of their parent.
        private var left: [CGRect] = []
        /// The role of what has the keyboard, which the rows may lack (a web page, a field of one point).
        private(set) var focusedRole: String?
        private var focus: AXUIElement?
        private var atFocus: AXNode?

        func focusEntry() -> AXEntry? {
            guard let focus, let n = atFocus, !n.role.isEmpty else { return nil }
            return AXEntry(el: focus, role: AXSnapshot.role(n), secure: n.secure, frame: n.frame ?? .zero, label: AXSnapshot.label(n, ax))
        }
        /// Read already, or to be read in another part.
        private var done = Set<AXKey>()
        private var focusListed = false

        init(display: CGRect, reach: Reach, ax: Timed, soon: @escaping () -> Bool) {
            (self.display, self.reach, self.ax, self.soon) = (display, reach, ax, soon)
        }

        func read(_ app: AXUIElement, _ win: AXUIElement?, menuOpen: Bool) {
            focus = ax.element(app, kAXFocusedUIElementAttribute)
            // What lies on top around the keyboard. A dialog that is not found here is still read with its window.
            var top: AXUIElement?, topLayer = Layer.window, cur = focus ?? win
            for i in 0..<maxDepth where i == 0 || !soon() {
                guard let el = cur, let n = ax.node(el) else { break }
                if i == 0, focus != nil { atFocus = n }
                if let l = AXSnapshot.layer(n) { (top, topLayer) = (el, l); break }
                if n.role == "AXWindow" { break }
                cur = ax.element(el, kAXParentAttribute)
            }
            focusedRole = focus.flatMap { f in atFocus.map(AXSnapshot.role) ?? ax.string(f, kAXRoleAttribute) }
            var titles: [(el: AXUIElement, node: AXNode)] = []
            if menuOpen {
                titles = barTitles(app)
                for t in titles where t.node.selected { t.node.children.forEach(menu) }
                if let n = ax.node(app) { n.children.forEach(menu) }
            }
            if reach != .window, let top, topLayer == .menu { menu(top) }
            if let win, top == nil, let sheet = ax.node(win)?.children.first(where: { !soon() && ax.string($0, kAXRoleAttribute) == "AXSheet" }) {
                // It holds up its window also when it did not take the keyboard.
                (top, topLayer) = (sheet, .sheet)
            }
            if let top, topLayer != .menu { visit(top, 0, display, Place(.dialog, topLayer), root: true) }
            for w in [win, reach == .window ? nil : ax.element(app, kAXMainWindowAttribute)] { w.map { visit($0, 0, display, Place(.window, .window), root: true) } }
            if reach != .window {
                for w in ax.elements(app, kAXWindowsAttribute).prefix(12) where !done.contains(AXKey(w)) {
                    if let n = ax.node(w), let l = AXSnapshot.layer(n) { visit(w, 0, display, Place(.other, l), root: true) }
                }
            }
            if reach == .task {
                let bar = Place(.bar, .menubar)
                for t in titles.isEmpty ? barTitles(app) : titles {
                    let label = AXSnapshot.label(t.node, ax)
                    guard !label.isEmpty else { continue }
                    menus.append(label)
                    add(t.el, t.node, bar, label)
                }
            }
            // A text area of a web page is often a plain group, which is no control by its role.
            if !focusListed, let focus, let n = atFocus, n.frame.map({ $0.width >= 2 && $0.height >= 2 }) ?? false, !["", "AXWindow", "AXApplication", "AXMenu"].contains(n.role) {
                add(focus, n, Place(top == nil ? .window : .dialog, topLayer), AXSnapshot.label(n, ax), rank: 1)
            }
        }

        /// The first menu is the Apple menu.
        private func barTitles(_ app: AXUIElement) -> [(el: AXUIElement, node: AXNode)] {
            let bar = ax.element(app, kAXMenuBarAttribute).flatMap(ax.node)
            return (bar?.children ?? []).dropFirst().prefix(30).compactMap { el in ax.node(el).map { (el, $0) } }
        }

        private func menu(_ el: AXUIElement) {
            guard let n = ax.node(el), n.role == "AXMenu", (n.frame?.width ?? 0) > 1, (n.frame?.height ?? 0) > 1 else { return }
            visit(el, 0, display, Place(.menu, .menu), root: true)
        }

        private func visit(_ el: AXUIElement, _ depth: Int, _ area: CGRect, _ place: Place, root: Bool = false) {
            nodes += 1
            if nodes > maxNodes || ax.late() { short = true; return }
            guard let a = ax.node(el) else { return }
            var place = place
            if root || AXSnapshot.layer(a) != nil { guard done.insert(AXKey(el)).inserted else { return } }
            if !root, let l = AXSnapshot.layer(a) { place = Place(l == .menu ? .menu : .other, l) }
            // A dialog may reach over the edge of its window, and a menu does.
            var area = AXSnapshot.layer(a) == nil ? area : display
            if let f = a.frame, f.width > 0, f.height > 0, !f.intersects(area) { return }
            let role = AXSnapshot.role(a)
            if let f = a.frame, f.width >= 2, f.height >= 2 {
                if ["AXScrollArea", "AXWindow", "AXSheet"].contains(role) { area = area.intersection(f) }
                if let r = AXSnapshot.rank(role) {
                    let label = AXSnapshot.label(a, ax)
                    if role == "AXStaticText" { a.value.map { place.text.append($0) } }
                    if role != "AXStaticText" || !label.isEmpty { add(el, a, place, label, rank: r) }
                }
            }
            if leaves.contains(role) {
                // The open list of a pop-up, or the submenu under the pointer.
                if ["AXPopUpButton", "AXMenuButton"].contains(role) || role == "AXMenuItem" && a.selected { a.children.prefix(3).forEach(menu) }
                return
            }
            var kids = a.children
            // Only the rows on the screen: a mailbox has thousands.
            if ["AXTable", "AXOutline"].contains(role) {
                let rows = ax.elements(el, kAXVisibleRowsAttribute)
                if !rows.isEmpty { kids = rows }
            } else if role == "AXList" {
                let seen = ax.elements(el, kAXVisibleChildrenAttribute)
                if !seen.isEmpty { kids = seen }
            }
            if kids.isEmpty { return }
            if depth >= maxDepth || kids.count > 500 { left.append(a.frame ?? area) }
            if depth >= maxDepth { return }
            for c in kids.prefix(500) {
                visit(c, depth + 1, area, place)
                if nodes > maxNodes || ax.late() { return }
            }
        }

        private func add(_ el: AXUIElement, _ a: AXNode, _ place: Place, _ label: String, rank: Int = 11) {
            let focused = focus.map { CFEqual($0, el) } ?? a.focused
            if focused { focusListed = true }
            let role = AXSnapshot.role(a)
            found.append(Found(row: ListedElement(el: el, role: role, label: label, frame: a.frame ?? .zero, enabled: a.enabled, focused: focused,
                                                  selected: a.selected, secure: a.secure, value: !a.secure && textRoles.contains(role) ? a.value : nil,
                                                  state: AXSnapshot.state(a, el, ax), layer: place.layer),
                               place: place, rank: rank))
        }

        /// How far beside a confirm button robind looks for the text it confirms (`DIALOG_REACH` in hands.rs), in points.
        private static let dialogReach: CGFloat = 300

        /// Whether what the walk left out may be the text of a dialog beside one of its buttons.
        private func leftBesideButton(_ rows: [ListedElement]) -> Bool {
            if left.isEmpty { return false }
            let reach = Walker.dialogReach
            let buttons = rows.filter { $0.role == "AXButton" }.map(\.frame).map {
                CGRect(x: $0.minX - reach, y: $0.minY - reach, width: $0.width + 2 * reach, height: $0.height + reach)
            }
            return left.contains { f in buttons.contains { $0.intersects(f) } }
        }

        /// The rows, what matters first, and whether some are missing. The element with the keyboard is always there.
        func list() -> ([ListedElement], Bool) {
            let sorted = found.enumerated().sorted {
                ($0.element.place.part.rawValue, $0.element.rank, $0.offset) < ($1.element.place.part.rawValue, $1.element.rank, $1.offset)
            }.map(\.element)
            let isText = { (f: Found) in f.row.role == "AXStaticText" }
            let max = reach.rows, texts = sorted.filter(isText).count, share = min(texts, reach.texts)
            var controls = min(sorted.count - texts, max - share), text = min(texts, max - controls)
            var kept = sorted.filter { f in
                if isText(f) { text -= 1; return text >= 0 }
                controls -= 1
                return controls >= 0
            }
            if let f = sorted.first(where: { $0.row.focused }), !kept.contains(where: { $0.row.focused }), let last = kept.lastIndex(where: { !isText($0) }) { kept[last] = f }
            return (kept.map { f in
                var r = f.row
                r.dialog = f.place.dialog
                return r
            }, short || ax.refused || kept.count < sorted.count || leftBesideButton(sorted.map(\.row)))
        }
    }
}
