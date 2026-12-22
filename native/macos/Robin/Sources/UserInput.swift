import AppKit

/// Source marker carried by every synthetic event Robin posts, so it is never taken for the user's own input.
let robinEventMarker: Int64 = 0x524F_4249_4E  // "ROBIN"

extension NSEvent {
    /// True for an event Robin posted itself.
    var isRobins: Bool { cgEvent?.getIntegerValueField(.eventSourceUserData) == robinEventMarker }
}

/// Reports input that is not Robin's own: `user_input{kind, t}` with kind pointer (30 points of travel since the last
/// report), click, scroll, key. Always on, at most one report per 100 ms per kind. Only the kind and time leave this
/// class: never a key code, character or position. Esc is reported as kind `esc`, unthrottled. Cmd-Z is reported as
/// kind `key` with `key: "undo"`, unthrottled (the running user monitor counts undos). Of what goes to Robin's own
/// windows (a lesson's answer field) only Esc is reported.
@MainActor
final class UserInputMonitor {
    private let daemon: Daemon
    private var lastSent: [String: Double] = [:]
    private var lastPointer = NSEvent.mouseLocation
    private var monitor: Any?
    private var localMonitor: Any?

    init(daemon: Daemon) { self.daemon = daemon }

    func start() {
        let mask: NSEvent.EventTypeMask = [.mouseMoved, .leftMouseDragged, .rightMouseDragged, .leftMouseDown,
                                           .rightMouseDown, .scrollWheel, .keyDown]
        monitor = NSEvent.addGlobalMonitorForEvents(matching: mask) { [weak self] e in
            MainActor.assumeIsolated { self?.handle(e) }
        }
        // The global monitor sees no key sent to Robin itself. No press reaches both.
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in
            if UserInputMonitor.isUsersEsc(e) { MainActor.assumeIsolated { self?.sendEsc() } }
            return e
        }
        log("user input monitor \(monitor == nil ? "unavailable" : "on")")
    }

    private func report(_ kind: String) {
        let now = nowMs()
        if let t = lastSent[kind], now - t < 100 { return }
        lastSent[kind] = now
        daemon.send(["type": "user_input", "kind": kind, "t": now])
    }

    nonisolated static func isUsersEsc(_ e: NSEvent) -> Bool { e.keyCode == 53 && !e.isARepeat && !e.isRobins }

    /// Never throttled: the daemon stops the task on two within 1 s.
    private func sendEsc() { daemon.send(["type": "user_input", "kind": "esc", "t": nowMs()]) }

    private func handle(_ e: NSEvent) {
        switch e.type {
        case .mouseMoved, .leftMouseDragged, .rightMouseDragged:
            let p = NSEvent.mouseLocation
            if e.isRobins { lastPointer = p; return }
            if hypot(p.x - lastPointer.x, p.y - lastPointer.y) >= 30 {
                lastPointer = p
                report("pointer")
            }
        case .leftMouseDown, .rightMouseDown:
            if !e.isRobins { report("click") }
        case .scrollWheel:
            if !e.isRobins { report("scroll") }
        case .keyDown:
            if e.isRobins { return }
            if e.keyCode == 53 {
                if UserInputMonitor.isUsersEsc(e) { sendEsc() }
            } else if e.keyCode == 6, !e.isARepeat,
                      e.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command {
                daemon.send(["type": "user_input", "kind": "key", "key": "undo", "t": nowMs()])
            } else {
                report("key")
            }
        default: break
        }
    }
}
