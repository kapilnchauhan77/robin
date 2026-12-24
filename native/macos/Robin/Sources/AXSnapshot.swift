import AppKit
import ApplicationServices

/// One element of the latest snapshot, kept so `act` can address it by id.
struct AXEntry {
    let el: AXUIElement
    let role: String
    let secure: Bool
    let frame: CGRect
}

/// Result of one walk: the JSON rows for the daemon and the live references behind them.
struct AXWalk: @unchecked Sendable {
    var elements: [[String: Any]] = []
    var entries: [String: AXEntry] = [:]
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
}

/// The element references of the latest snapshot (taken by a `capture_screen` with `ax: true`).
@MainActor
final class ElementStore {
    static let shared = ElementStore()
    private(set) var snapshot = ""
    private var entries: [String: AXEntry] = [:]

    func replace(_ w: AXWalk) -> String {
        snapshot = "s\(Int(nowMs()))"
        entries = w.entries
        return snapshot
    }

    func entry(_ id: String) -> AXEntry? { entries[id] }

    /// The id of a control in the last look. nil: it was not listed.
    func id(of el: AXUIElement) -> String? { entries.first { CFEqual($0.value.el, el) }?.key }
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

/// Every accessibility call of the hands and the reading goes through here, so the tests can bring a screen of their own.
protocol AXAccess: Sendable {
    func node(_ el: AXUIElement) -> AXNode?
    func element(_ el: AXUIElement, _ attr: String) -> AXUIElement?
    func elements(_ el: AXUIElement, _ attr: String) -> [AXUIElement]
    func string(_ el: AXUIElement, _ attr: String) -> String?
    func pid(_ el: AXUIElement) -> pid_t
    func app(_ pid: pid_t) -> AXUIElement
    /// What has the keyboard. `pid`: the app in front, asked when macOS as a whole does not say.
    func focused(_ pid: pid_t?) -> AXUIElement?
    func at(_ p: CGPoint) -> AXUIElement?
    func press(_ el: AXUIElement) -> AXError
    func set(_ el: AXUIElement, _ attr: String, _ v: CFTypeRef) -> AXError
    func canSet(_ el: AXUIElement, _ attr: String) -> Bool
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
    func focused(_ pid: pid_t?) -> AXUIElement? {
        element(AXUIElementCreateSystemWide(), kAXFocusedUIElementAttribute) ?? pid.flatMap { element(app($0), kAXFocusedUIElementAttribute) }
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

/// Reads the front window's controls. Frames are global points, top-left origin, the space the ink uses.
enum AXSnapshot {
    nonisolated static let maxElements = 200
    nonisolated static let budget: CFAbsoluteTime = 0.150
    nonisolated static let maxDepth = 14
    nonisolated static let maxNodes = 3000

    nonisolated(unsafe) private static var checkedPids = Set<pid_t>()
    private static let lock = NSLock()

    nonisolated(unsafe) private static let attrNames: [CFString] = [
        kAXRoleAttribute, kAXSubroleAttribute, kAXTitleAttribute, kAXDescriptionAttribute, kAXPlaceholderValueAttribute,
        kAXHelpAttribute, kAXValueAttribute, kAXPositionAttribute, kAXSizeAttribute, kAXEnabledAttribute,
        kAXFocusedAttribute, kAXChildrenAttribute, kAXSelectedAttribute,
    ].map { $0 as CFString }

    /// Actionable roles first, in the order HANDS.md 1.6 lists them; static text last.
    private nonisolated static func rank(_ role: String) -> Int? {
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
        case "AXStaticText": return 11
        default: return nil
        }
    }

    /// Controls whose children are not walked (their label is read from a child text instead).
    private nonisolated static let leaves: Set<String> = [
        "AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXSwitch", "AXRadioButton", "AXLink", "AXTab",
        "AXMenuItem", "AXStaticText", "AXImage", "AXTextField", "AXTextArea", "AXSecureTextField", "AXSearchField",
        "AXComboBox", "AXSlider", "AXScrollBar", "AXIncrementor", "AXDisclosureTriangle",
    ]
    nonisolated static let textRoles: Set<String> = ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"]
    private nonisolated static let labelFromChild: Set<String> = [
        "AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXSwitch", "AXRadioButton", "AXLink", "AXTab",
        "AXMenuItem", "AXRow", "AXCell",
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

    private nonisolated static func joined(_ parts: [String]) -> String {
        String(parts.flatMap { $0.split(whereSeparator: \.isWhitespace) }.joined(separator: " ").prefix(200))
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

    private nonisolated static func window(_ app: AXUIElement) -> AXUIElement? {
        if let w = AXu.element(app, kAXFocusedWindowAttribute) ?? AXu.element(app, kAXMainWindowAttribute) { return w }
        var v: CFTypeRef?
        if AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v) == .success,
           let list = v as? [AnyObject], let first = list.first, CFGetTypeID(first) == AXUIElementGetTypeID() {
            return (first as! AXUIElement)
        }
        return nil
    }

    private struct Cand {
        let el: AXUIElement
        let rank: Int
        let order: Int
        var a: AXNode
        var label: String
    }

    /// Starts the walk off the main thread so it overlaps the screen capture.
    static func start(display: CGRect, pid: pid_t?) -> Task<AXWalk, Never> {
        Task.detached(priority: .userInitiated) { walk(display: display, pid: pid) }
    }

    nonisolated static func walk(display: CGRect, pid: pid_t?) -> AXWalk {
        let t0 = CFAbsoluteTimeGetCurrent()
        var out = AXWalk()
        guard AXIsProcessTrusted() else { out.trusted = false; return out }
        guard let pid, pid != getpid() else { out.empty = "no_app"; return out }
        let ax = MacAX(wait: 0.05), app = ax.app(pid)
        if prepare(app, pid: pid) { Thread.sleep(forTimeInterval: 0.04) }
        guard let win = window(app) else { out.empty = "no_window"; return out }
        out.title = AXu.string(win, kAXTitleAttribute).map { String($0.prefix(120)) }
        out.document = AXu.string(win, kAXDocumentAttribute).flatMap { $0.hasPrefix("file://") ? String($0.prefix(1024)) : nil }
        var visible = display
        if let wf = AXu.frame(win) { visible = display.intersection(wf); out.frame = wf }
        guard !visible.isNull, visible.width > 1, visible.height > 1 else { out.empty = "off_display"; return out }
        let deadline = t0 + budget
        var cands: [Cand] = []
        var nodes = 0

        func visit(_ el: AXUIElement, depth: Int) {
            nodes += 1
            if nodes > maxNodes || CFAbsoluteTimeGetCurrent() > deadline { return }
            guard var a = ax.node(el) else { return }
            if let f = a.frame, f.width > 0, f.height > 0, !f.intersects(visible) { return }
            if a.subrole == "AXSecureTextField" { a.role = "AXSecureTextField" }
            if let r = rank(a.role), let f = a.frame, f.width >= 2, f.height >= 2 {
                let label = label(a, ax, until: deadline)
                if a.role != "AXStaticText" || !label.isEmpty {
                    cands.append(Cand(el: el, rank: r, order: cands.count, a: a, label: label))
                }
            }
            guard depth < maxDepth, !leaves.contains(a.role) else { return }
            for c in a.children.prefix(300) {
                visit(c, depth: depth + 1)
                if nodes > maxNodes || CFAbsoluteTimeGetCurrent() > deadline { return }
            }
        }
        visit(win, depth: 0)

        cands.sort { $0.rank != $1.rank ? $0.rank < $1.rank : $0.order < $1.order }
        for (i, c) in cands.prefix(maxElements).enumerated() {
            let id = "e\(i + 1)"
            let f = c.a.frame ?? .zero
            let secure = c.a.role == "AXSecureTextField"
            var row: [String: Any] = [
                "id": id, "role": c.a.role, "label": c.label,
                "frame": ["x": f.minX.rounded(), "y": f.minY.rounded(), "w": f.width.rounded(), "h": f.height.rounded()],
                "enabled": c.a.enabled, "focused": c.a.focused,
            ]
            if secure { row["secure"] = true }
            else if textRoles.contains(c.a.role), let v = c.a.value {
                row["value"] = String(v.prefix(200))
                row["value_len"] = v.utf16.count  // the whole length: typing past the cut still shows
            }
            if c.a.selected { row["selected"] = true }
            out.elements.append(row)
            out.entries[id] = AXEntry(el: c.el, role: c.a.role, secure: secure, frame: f)
        }
        out.ms = Int((CFAbsoluteTimeGetCurrent() - t0) * 1000)
        return out
    }
}
