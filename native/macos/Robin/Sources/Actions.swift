import AppKit

/// Executes daemon actions on the Mac and reports back.
@MainActor
final class Actions {
    let daemon: Daemon
    init(daemon: Daemon) { self.daemon = daemon }

    func handle(_ m: [String: Any]) {
        guard let id = m["id"] as? String, let kind = m["kind"] as? String else { return }
        switch kind {
        case "open_app":
            guard let path = m["path"] as? String else { return reply(id, false, "missing path") }
            let cfg = NSWorkspace.OpenConfiguration()
            cfg.activates = true
            NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: path), configuration: cfg) { app, err in
                if app != nil { self.reply(id, true, nil) }
                else { self.reply(id, false, err?.localizedDescription ?? "app did not start") }
            }
        case "quit_app":
            guard let bid = m["bundle_id"] as? String else { return reply(id, false, "missing bundle_id") }
            if let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first {
                _ = app.terminate()
                reply(id, true, nil)
            } else { reply(id, false, "not running") }
        case "open_url":
            // https anywhere, or http to this Mac only (Robin's board on 127.0.0.1).
            guard let s = m["url"] as? String, let u = URL(string: s), u.host != nil,
                  u.scheme == "https" || (u.scheme == "http" && u.host == "127.0.0.1")
            else { return reply(id, false, "https only") }
            if NSWorkspace.shared.open(u) { reply(id, true, nil) } else { reply(id, false, "could not open url") }
        default:
            reply(id, false, "unknown kind")
        }
    }

    nonisolated private func reply(_ id: String, _ ok: Bool, _ err: String?) {
        log("action \(id) ok=\(ok)")
        daemon.send(["type": "action_result", "id": id, "ok": ok,
                     "error": err as Any? ?? NSNull(), "t_done": nowMs()])
    }
}

/// Reports the frontmost app to the daemon.
@MainActor
final class FrontApp {
    let daemon: Daemon
    init(daemon: Daemon) {
        self.daemon = daemon
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] n in
            let app = n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            MainActor.assumeIsolated { self?.report(app) }
        }
    }
    func report(_ app: NSRunningApplication? = NSWorkspace.shared.frontmostApplication) {
        guard let app else { return }
        daemon.send(["type": "front_app", "name": app.localizedName ?? "",
                     "bundle_id": app.bundleIdentifier as Any? ?? NSNull()])
    }
}
