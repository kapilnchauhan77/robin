import AppKit

/// Source marker carried by every synthetic event Robin posts, so it is never taken for the user's own input.
let robinEventMarker: Int64 = 0x524F_4249_4E  // "ROBIN"

extension NSEvent {
    /// True for an event Robin posted itself.
    var isRobins: Bool { cgEvent?.getIntegerValueField(.eventSourceUserData) == robinEventMarker }
}

/// Reports input that is not Robin's own: `user_input{kind, t}` with kind pointer (30 points of travel since the last
/// report), click, scroll, key. Always on, at most one report per 100 ms per kind. Only the kind and time leave this
/// class: never a key code, character or position. Esc twice within 1 s sends kind `stop`.
@MainActor
final class UserInputMonitor {
    private let daemon: Daemon
    private var lastSent: [String: Double] = [:]
    private var lastPointer = NSEvent.mouseLocation
    private var escAt: Double = 0
    private var monitor: Any?

    init(daemon: Daemon) { self.daemon = daemon }

    func start() {
        let mask: NSEvent.EventTypeMask = [.mouseMoved, .leftMouseDragged, .rightMouseDragged, .leftMouseDown,
                                           .rightMouseDown, .scrollWheel, .keyDown]
        monitor = NSEvent.addGlobalMonitorForEvents(matching: mask) { [weak self] e in
            MainActor.assumeIsolated { self?.handle(e) }
        }
        log("user input monitor \(monitor == nil ? "unavailable" : "on")")
    }

    private func report(_ kind: String) {
        let now = nowMs()
        if let t = lastSent[kind], now - t < 100 { return }
        lastSent[kind] = now
        daemon.send(["type": "user_input", "kind": kind, "t": now])
    }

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
            report("key")
            if e.keyCode == 53 && !e.isARepeat {
                let now = nowMs()
                if now - escAt <= 1000 {
                    escAt = 0
                    daemon.send(["type": "user_input", "kind": "stop", "t": now])
                } else { escAt = now }
            }
        default: break
        }
    }
}
