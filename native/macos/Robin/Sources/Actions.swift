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
            openApp(path: path) { ok, err in self.reply(id, ok, err) }
        case "quit_app":
            guard let bid = m["bundle_id"] as? String else { return reply(id, false, "missing bundle_id") }
            if let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first {
                _ = app.terminate()
                reply(id, true, nil)
            } else { reply(id, false, "not running") }
        case "open_url":
            let (ok, err) = openURL(m["url"] as? String)
            reply(id, ok, err)
        case "restart_app":
            // Test runs (--audio-file) must not start a second copy.
            if CommandLine.arguments.contains("--audio-file") { log("restart skipped (test audio)"); return reply(id, true, nil) }
            reply(id, true, nil)
            // Let the result reach robind before it is stopped.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { Relaunch.now() }
        default:
            reply(id, false, "unknown kind")
        }
    }

    func openApp(path: String, done: @escaping @MainActor (Bool, String?) -> Void) {
        let cfg = NSWorkspace.OpenConfiguration()
        cfg.activates = true
        NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: path), configuration: cfg) { app, err in
            let ok = app != nil
            let msg: String? = ok ? nil : (err?.localizedDescription ?? "app did not start")
            Task { @MainActor in done(ok, msg) }
        }
    }

    /// https only. robind opens Robin's own board (http on 127.0.0.1) itself.
    func openURL(_ s: String?) -> (Bool, String?) {
        guard let s, let u = URL(string: s), u.host != nil, u.scheme == "https" else { return (false, "https only") }
        return NSWorkspace.shared.open(u) ? (true, nil) : (false, "could not open url")
    }

    nonisolated private func reply(_ id: String, _ ok: Bool, _ err: String?) {
        log("action \(id) ok=\(ok)")
        daemon.send(["type": "action_result", "id": id, "ok": ok,
                     "error": err as Any? ?? NSNull(), "t_done": nowMs()])
    }
}

/// Reports the frontmost app to the daemon. Never Robin itself: with its settings in front, the user's app is the one from
/// before.
@MainActor
final class FrontApp {
    let daemon: Daemon
    /// What robind has of rules.md.
    var rules: () -> SettingsState.Rules? = { nil }
    private var last: NSRunningApplication?
    private var sent = ""
    init(daemon: Daemon) {
        self.daemon = daemon
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] n in
            let app = n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            MainActor.assumeIsolated { if app?.processIdentifier != getpid() { self?.report(app) } }
        }
    }
    func report(_ app: NSRunningApplication? = NSWorkspace.shared.frontmostApplication) {
        // A robind that just started knows no app yet, so it gets the one from before.
        guard let app = app?.processIdentifier == getpid() ? last : app else { return }
        last = app
        let names = AppNames(app)
        sent = names.forRobind(rules())
        daemon.send(["type": "front_app", "name": sent, "names": names.all, "bundle_id": app.bundleIdentifier as Any? ?? NSNull()])
    }
    /// rules.md may have the app in front under another name now.
    func rulesChanged() {
        if let last, AppNames(last).forRobind(rules()) != sent { report(last) }
    }
}

/// Quits Robin and opens it again once this process is gone (robind goes and comes back with it).
@MainActor
enum Relaunch {
    static func now() {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; /usr/bin/open \"$0\"",
                       Bundle.main.bundlePath, String(getpid())]
        do { try p.run(); log("relaunching") } catch { log("relaunch failed: \(error.localizedDescription)"); return }
        NSApp.terminate(nil)
        // Still here: the user chose not to quit. A later quit must not open Robin again.
        p.terminate()
    }
}
