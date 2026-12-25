import AppKit
import ApplicationServices

/// One Notification Center banner as read through Accessibility.
struct Banner: Sendable {
    let app: String
    let title: String
    let body: String
}

/// P5 notification summary: reads Notification Center banners (process `com.apple.notificationcenterui`) through
/// Accessibility and sends `notification{app, names, title, body, t}` to robind. A light poll every 2 s: with no banner on
/// screen it reads one attribute. robind decides what to ignore (rules.md `## Ignore apps`); the app only reads.
/// The log gets counts only, never what a banner says.
@MainActor
final class NotificationWatcher {
    private let daemon: Daemon
    private var timer: Timer?
    /// Banners already sent (app, title, body), with when last on screen: a banner is read many times.
    private var seen: [String: Double] = [:]
    /// Those of them on screen ever since they were sent.
    private var showing: Set<String> = []
    /// Banners read while robind was away, for when it is back. In memory only.
    private var unsent: [[String: Any]] = []
    private static let unsentMax = 100
    private let queue = DispatchQueue(label: "robin.notifications", qos: .utility)
    private var reading = false

    var running: () -> [AppNames] = { NSWorkspace.shared.runningApplications.filter { $0.activationPolicy != .prohibited }.map { AppNames($0) } }

    init(daemon: Daemon) { self.daemon = daemon }

    func start() {
        guard timer == nil else { return }
        timer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
    }

    /// Reads no banner any more, sends none that was read, and forgets those it saw.
    func stop() {
        timer?.invalidate()
        timer = nil
        seen = [:]
        showing = []
        unsent = []
    }

    private func poll() {
        // Robin never asks for Accessibility on its own: without it there is nothing to read.
        guard !reading, AXIsProcessTrusted(),
              let pid = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.notificationcenterui").first?.processIdentifier
        else { return }
        reading = true
        queue.async { [weak self] in
            let banners = NotificationReader.read(pid: pid)
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.deliver(banners) }
            }
        }
    }

    /// A banner has one of the app's names, and the list of ignored apps can have another.
    private func names(_ banner: String) -> AppNames {
        var a = AppNames(name: plainName(banner))
        if !a.name.isEmpty { a.others = running().first { $0.entry(in: [a.name]) != nil }?.all ?? [] }
        return a
    }

    func deliver(_ banners: [Banner]) {
        reading = false
        guard timer != nil else { return }
        let now = nowMs()
        for b in fresh(banners, now: now) {
            if b.app.caseInsensitiveCompare("Robin") == .orderedSame { continue }
            let app = names(b.app)
            unsent.append(["type": "notification", "app": app.name, "names": app.all, "title": b.title, "body": String(b.body.prefix(1000)), "t": now])
        }
        unsent = unsent.suffix(Self.unsentMax)
        if unsent.isEmpty || !daemon.connected { return }
        for m in unsent { daemon.send(m) }
        log("notifications sent=\(unsent.count)")
        unsent = []
    }

    /// The banners not sent in the last 10 minutes. One that stays on screen after it was sent stays seen. A repeat that
    /// was held back does not count as seen again: with previews hidden, every message of an app looks the same.
    func fresh(_ banners: [Banner], now: Double) -> [Banner] {
        func key(_ b: Banner) -> String { b.app + "\u{1}" + b.title + "\u{1}" + b.body }
        showing.formIntersection(banners.map(key))
        for k in showing { seen[k] = now }
        seen = seen.filter { now - $0.value < 600_000 }
        return banners.filter { b in
            guard seen[key(b)] == nil else { return false }
            seen[key(b)] = now
            showing.insert(key(b))
            return true
        }
    }
}

/// Reads banners out of Notification Center's windows. Tolerant of layout changes between macOS versions: a banner is
/// a group whose subrole starts with `AXNotificationCenter` (Sonoma and later: `AXNotificationCenterBanner`,
/// `AXNotificationCenterAlert`), or failing that one that offers a custom "Close" action. Its static texts are the
/// title and body; the app name comes from the group's description ("Mail, Dana, Slides…") when it has one.
enum NotificationReader {
    nonisolated static let maxDepth = 12
    nonisolated static let maxNodes = 600
    nonisolated static let budget: CFAbsoluteTime = 0.100

    nonisolated static func read(pid: pid_t) -> [Banner] {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.25)
        let windows = children(app, kAXWindowsAttribute)
        if windows.isEmpty { return [] }
        let deadline = CFAbsoluteTimeGetCurrent() + budget
        var nodes = 0
        var out: [Banner] = []
        func walk(_ el: AXUIElement, _ depth: Int) {
            nodes += 1
            if depth > maxDepth || nodes > maxNodes || CFAbsoluteTimeGetCurrent() > deadline { return }
            if isBanner(el) {
                if let b = banner(el) { out.append(b) }
                return
            }
            for c in children(el, kAXChildrenAttribute) { walk(c, depth + 1) }
        }
        for w in windows { walk(w, 0) }
        return out
    }

    nonisolated static func children(_ el: AXUIElement, _ attr: String) -> [AXUIElement] {
        var v: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &v) == .success, let arr = v as? [AXUIElement] else { return [] }
        return arr
    }

    nonisolated static func isBanner(_ el: AXUIElement) -> Bool {
        if AXu.string(el, kAXSubroleAttribute)?.hasPrefix("AXNotificationCenter") == true { return true }
        guard AXu.string(el, kAXRoleAttribute) == "AXGroup" else { return false }
        var names: CFArray?
        guard AXUIElementCopyActionNames(el, &names) == .success, let list = names as? [String] else { return false }
        return list.contains { $0.contains("Name:Close") }
    }

    /// Static texts under the banner, in reading order (at most 8, depth 6).
    nonisolated static func texts(_ el: AXUIElement, _ depth: Int = 0, into out: inout [String]) {
        if depth > 6 || out.count >= 8 { return }
        for c in children(el, kAXChildrenAttribute) {
            let role = AXu.string(c, kAXRoleAttribute)
            if role == "AXStaticText" || role == "AXTextArea" {
                if let s = (AXu.string(c, kAXValueAttribute) ?? AXu.string(c, kAXDescriptionAttribute))?
                    .trimmingCharacters(in: .whitespacesAndNewlines), !s.isEmpty, !out.contains(s) {
                    out.append(s)
                }
            } else {
                texts(c, depth + 1, into: &out)
            }
        }
    }

    nonisolated static func banner(_ el: AXUIElement) -> Banner? {
        var parts: [String] = []
        texts(el, into: &parts)
        let desc = (AXu.string(el, kAXDescriptionAttribute) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let descParts = desc.components(separatedBy: ", ").filter { !$0.isEmpty }
        if parts.isEmpty {
            // Only a description: "App, Title, Body".
            guard descParts.count >= 2 else { return nil }
            return Banner(app: descParts[0], title: descParts[1], body: descParts.dropFirst(2).joined(separator: ", "))
        }
        let title = parts[0]
        let body = parts.dropFirst().joined(separator: "\n")
        // The app name only when the banner names it apart from its texts. Anything else is "" (unknown): a guess
        // could put a sender or subject where robind expects an app name.
        var app = ""
        if let first = descParts.first, first != title, !parts.contains(first) {
            app = first
        } else if let t = AXu.string(el, kAXTitleAttribute)?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !t.isEmpty, t != title, !parts.contains(t) {
            app = t
        }
        return Banner(app: app, title: title, body: body)
    }
}
