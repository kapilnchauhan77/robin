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
    /// The process it read.
    var pid: pid_t?
    /// The window has more elements than there was time or room for, or some beside a button are nested too deep.
    var cut = false
    /// The role of the focused element, which `elements` may lack (a web page, a field of one point). The element itself
    /// is in `entries`, under `focusId`.
    var focusedRole: String?
    /// robind names the focused element so when `elements` lacks it (`UNLISTED` in hands.rs).
    static let focusId = "focus"
}

/// The element references of the latest snapshot (taken by a `capture_screen` with `ax: true`).
@MainActor
final class ElementStore {
    static let shared = ElementStore()
    private(set) var snapshot = ""
    /// The process its elements are from.
    private(set) var pid: pid_t?
    private var entries: [String: AXEntry] = [:]

    func replace(_ w: AXWalk) -> String {
        snapshot = "s\(Int(nowMs()))"
        entries = w.entries
        pid = w.pid
        return snapshot
    }

    func entry(_ id: String) -> AXEntry? { entries[id] }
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
    private nonisolated static let textRoles: Set<String> = ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"]
    private nonisolated static let labelFromChild: Set<String> = [
        "AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXSwitch", "AXRadioButton", "AXLink", "AXTab",
        "AXMenuItem", "AXRow", "AXCell",
    ]

    struct Attrs {
        var role = "", subrole = ""
        var title: String?, desc: String?, placeholder: String?, help: String?, value: String?
        var frame: CGRect?
        var enabled = true, focused = false, selected = false
        var children: [AXUIElement] = []
    }

    nonisolated static func fetch(_ el: AXUIElement) -> Attrs? {
        var raw: CFArray?
        guard AXUIElementCopyMultipleAttributeValues(el, attrNames as CFArray, AXCopyMultipleAttributeOptions(rawValue: 0), &raw) == .success,
              let arr = raw as? [AnyObject], arr.count == attrNames.count else { return nil }
        var a = Attrs()
        a.role = arr[0] as? String ?? ""
        a.subrole = arr[1] as? String ?? ""
        a.title = arr[2] as? String
        a.desc = arr[3] as? String
        a.placeholder = arr[4] as? String
        a.help = arr[5] as? String
        a.value = arr[6] as? String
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

    private nonisolated static func childText(_ kids: [AXUIElement], depth: Int, deadline: CFAbsoluteTime) -> String? {
        for c in kids.prefix(5) {
            if CFAbsoluteTimeGetCurrent() > deadline { return nil }
            guard let a = fetch(c) else { continue }
            if a.role == "AXStaticText" {
                if let v = [a.value, a.title, a.desc].compactMap({ $0 }).first(where: { !$0.isEmpty }) { return v }
            } else if depth > 0, let t = childText(a.children, depth: depth - 1, deadline: deadline) { return t }
        }
        return nil
    }

    private nonisolated static func label(_ a: Attrs, deadline: CFAbsoluteTime) -> String {
        var label = [a.title, a.desc, a.placeholder, a.help].compactMap { $0 }
            .first(where: { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) ?? ""
        if a.role == "AXStaticText" { label = a.value ?? label }
        if label.isEmpty, labelFromChild.contains(a.role) { label = childText(a.children, depth: 2, deadline: deadline) ?? "" }
        return String(label.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
    }

    /// The label an element has now. Nil: it is gone, or its app does not answer.
    nonisolated static func label(of el: AXUIElement) -> String? {
        AXUIElementSetMessagingTimeout(el, 0.25)
        defer { AXUIElementSetMessagingTimeout(el, 0) }  // back to the usual one
        return fetch(el).map { label($0, deadline: CFAbsoluteTimeGetCurrent() + 0.25) }
    }

    /// Whether an element has the focus now, by the attribute the walk reads.
    nonisolated static func isFocused(_ el: AXUIElement) -> Bool {
        AXUIElementSetMessagingTimeout(el, 0.25)
        defer { AXUIElementSetMessagingTimeout(el, 0) }
        var v: CFTypeRef?
        return AXUIElementCopyAttributeValue(el, kAXFocusedAttribute as CFString, &v) == .success && (v as? NSNumber)?.boolValue == true
    }

    /// The element that has the focus in an app now, as the walk reads it.
    nonisolated static func focusedElement(of pid: pid_t) -> AXUIElement? {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.25)
        return AXu.element(app, kAXFocusedUIElementAttribute)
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
        var a: Attrs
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
        out.pid = pid
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.05)
        if prepare(app, pid: pid) { Thread.sleep(forTimeInterval: 0.04) }
        guard let win = window(app) else { out.empty = "no_window"; return out }
        out.title = AXu.string(win, kAXTitleAttribute).map { String($0.prefix(120)) }
        out.document = AXu.string(win, kAXDocumentAttribute).flatMap { $0.hasPrefix("file://") ? String($0.prefix(1024)) : nil }
        if let f = AXu.element(app, kAXFocusedUIElementAttribute) { keepFocus(f, deadline: t0 + budget, into: &out) }
        var visible = display
        if let wf = AXu.frame(win) { visible = display.intersection(wf); out.frame = wf }
        guard !visible.isNull, visible.width > 1, visible.height > 1 else { out.empty = "off_display"; return out }
        list(win, visible: visible, deadline: t0 + budget, into: &out)
        out.ms = Int((CFAbsoluteTimeGetCurrent() - t0) * 1000)
        return out
    }

    /// Keeps the element that has the focus, so that `act` can check that it still does. `read` as in `list`.
    nonisolated static func keepFocus(_ el: AXUIElement, deadline: CFAbsoluteTime, into out: inout AXWalk, read: (AXUIElement) -> Attrs? = fetch) {
        guard let a = read(el), !a.role.isEmpty else { return }
        let secure = a.role == "AXSecureTextField" || a.subrole == "AXSecureTextField"
        let role = secure ? "AXSecureTextField" : a.role
        out.focusedRole = role
        out.entries[AXWalk.focusId] = AXEntry(el: el, role: role, secure: secure, frame: a.frame ?? .zero, label: label(a, deadline: deadline))
    }

    /// How far beside a confirm button robind looks for the text it confirms (`DIALOG_REACH` in hands.rs), in points.
    private nonisolated static let reach: CGFloat = 300

    /// Lists the controls of `win`. `read` gives an element's attributes.
    nonisolated static func list(_ win: AXUIElement, visible: CGRect, deadline: CFAbsoluteTime, into out: inout AXWalk, read: (AXUIElement) -> Attrs? = fetch) {
        var cands: [Cand] = []
        var nodes = 0
        // Where the walk left children out.
        var left: [CGRect] = []

        func visit(_ el: AXUIElement, depth: Int) {
            nodes += 1
            if nodes > maxNodes || CFAbsoluteTimeGetCurrent() > deadline { return }
            guard var a = read(el) else { return }
            if let f = a.frame, f.width > 0, f.height > 0, !f.intersects(visible) { return }
            if a.subrole == "AXSecureTextField" { a.role = "AXSecureTextField" }
            if let r = rank(a.role), let f = a.frame, f.width >= 2, f.height >= 2 {
                let label = label(a, deadline: deadline)
                if a.role != "AXStaticText" || !label.isEmpty {
                    cands.append(Cand(el: el, rank: r, order: cands.count, a: a, label: label))
                }
            }
            guard !leaves.contains(a.role) else { return }
            if a.children.count > (depth < maxDepth ? 300 : 0) { left.append(a.frame ?? visible) }
            guard depth < maxDepth else { return }
            for c in a.children.prefix(300) {
                visit(c, depth: depth + 1)
                if nodes > maxNodes || CFAbsoluteTimeGetCurrent() > deadline { return }
            }
        }
        visit(win, depth: 0)
        // The text of a dialog may be among what is left out beside its button.
        let buttons = cands.filter { $0.a.role == "AXButton" }.compactMap(\.a.frame).map {
            CGRect(x: $0.minX - reach, y: $0.minY - reach, width: $0.width + 2 * reach, height: $0.height + reach)
        }
        out.cut = nodes > maxNodes || cands.count > maxElements || CFAbsoluteTimeGetCurrent() > deadline
            || left.contains { f in buttons.contains { $0.intersects(f) } }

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
            out.entries[id] = AXEntry(el: c.el, role: c.a.role, secure: secure, frame: f, label: c.label)
        }
    }
}
