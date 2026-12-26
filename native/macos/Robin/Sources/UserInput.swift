import AppKit

/// Source marker carried by every synthetic event Robin posts, so it is never taken for the user's own input.
let robinEventMarker: Int64 = 0x524F_4249_4E  // "ROBIN"

extension NSEvent {
    /// True for an event Robin posted itself.
    var isRobins: Bool { cgEvent?.getIntegerValueField(.eventSourceUserData) == robinEventMarker }
}

/// The user's clicks and keys, counted: what Robin does by itself stops at the next one, before robind hears of it.
/// Nothing else about them is kept.
@MainActor
enum UserTouch {
    private(set) static var count = 0
    static func happened() { count += 1 }
}

/// Reports input that is not Robin's own: `user_input{kind, t}` with kind pointer (30 points of travel since the last
/// report), click, scroll, key. Always on, at most one report per 100 ms per kind. Only the kind and time leave this
/// class: never a key code, character or position. Esc is reported as kind `esc`, unthrottled. Cmd-Z is reported as
/// kind `key` with `key: "undo"`, unthrottled (the running user monitor counts undos). Of what goes to Robin's own
/// panels (a lesson's answer field) only Esc is reported. Clicks and keys in the settings window count too: the user is
/// here.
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
                                           .rightMouseDown, .otherMouseDown, .scrollWheel, .keyDown]
        monitor = NSEvent.addGlobalMonitorForEvents(matching: mask) { [weak self] e in
            MainActor.assumeIsolated { self?.handle(e) }
        }
        // The global monitor sees no event sent to Robin itself. No press reaches both.
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown]) { [weak self] e in
            MainActor.assumeIsolated { self?.own(e) }
            return e
        }
        log("user input monitor \(monitor == nil ? "unavailable" : "on")")
    }

    /// An event of one of Robin's own windows.
    func own(_ e: NSEvent) {
        if !e.isRobins { UserTouch.happened() }
        let settings = e.window?.isSettings == true
        // With an approval card up, Esc in Settings or in the command bar must not refuse it and also stop the task that waits
        // for it: the card takes the key, once.
        if e.type == .keyDown, UserInputMonitor.isUsersEsc(e), !((settings || e.window is BarPanel) && ChoiceCard.takesEsc) { return sendEsc() }
        if settings && !e.isRobins { report(e.type == .keyDown ? "key" : "click") }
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

    /// An event of another app's window.
    func handle(_ e: NSEvent) {
        switch e.type {
        case .mouseMoved, .leftMouseDragged, .rightMouseDragged:
            let p = NSEvent.mouseLocation
            if e.isRobins { lastPointer = p; return }
            if hypot(p.x - lastPointer.x, p.y - lastPointer.y) >= 30 {
                lastPointer = p
                report("pointer")
            }
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            if !e.isRobins { UserTouch.happened(); report("click") }
        case .scrollWheel:
            if !e.isRobins { report("scroll") }
        case .keyDown:
            if e.isRobins { return }
            UserTouch.happened()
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
