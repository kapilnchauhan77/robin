import AppKit
import UniformTypeIdentifiers

/// Opens the links and files of a task. What could run something, or leave for a place that is not a web page, comes back
/// as `needs_ok`: robind asks the user and sends it again with `asked`.
@MainActor
struct Opener {
    var open: (URL) -> Bool = { NSWorkspace.shared.open($0) }
    /// The bundle id of the app that opens this file.
    var app: (URL) -> String? = { NSWorkspace.shared.urlForApplication(toOpen: $0).flatMap(Bundle.init(url:))?.bundleIdentifier }

    func link(_ s: String, asked: Bool) throws {
        guard let u = URL(string: s), let scheme = u.scheme?.lowercased() else { throw HErr("not a link") }
        // The dot's links go through robind's own check only.
        if scheme == "codex" { throw HErr("refused") }
        let host = u.host ?? ""
        let known = scheme == "mailto" || scheme == "https" && !host.isEmpty || scheme == "http" && Opener.isLocal(host)
        guard known || asked else { throw HErr("needs_ok") }
        if !open(u) { throw HErr("could not open url") }
    }

    /// This Mac, or an address of a private network.
    nonisolated static func isLocal(_ host: String) -> Bool {
        let h = host.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        if h == "localhost" || h.hasSuffix(".localhost") { return true }
        var v4 = in_addr(), v6 = in6_addr()
        func near(_ b: [UInt8]) -> Bool {
            b[0] == 127 || b[0] == 10 || b[0] == 172 && (16...31).contains(b[1]) || b[0] == 192 && b[1] == 168 || b[0] == 169 && b[1] == 254
        }
        if inet_pton(AF_INET, h, &v4) == 1 { return near(withUnsafeBytes(of: &v4) { Array($0) }) }
        guard inet_pton(AF_INET6, h.split(separator: "%").first.map(String.init) ?? h, &v6) == 1 else { return false }
        let b = withUnsafeBytes(of: &v6) { Array($0) }
        if b[0..<10].allSatisfy({ $0 == 0 }) && b[10] == 0xff && b[11] == 0xff { return near(Array(b[12...])) }
        return b[0..<15].allSatisfy { $0 == 0 } && b[15] == 1 || b[0] & 0xfe == 0xfc || b[0] == 0xfe && b[1] & 0xc0 == 0x80
    }

    func path(_ s: String, asked: Bool) throws {
        let s = (s as NSString).expandingTildeInPath
        guard s.hasPrefix("/") else { throw HErr("no such file") }
        // The real file, not what points to it.
        var u = URL(fileURLWithPath: s).resolvingSymlinksInPath()
        if (try? u.resourceValues(forKeys: [.isAliasFileKey]))?.isAliasFile == true, let to = try? URL(resolvingAliasFileAt: u, options: [.withoutUI, .withoutMounting]) {
            u = to.resolvingSymlinksInPath()
        }
        guard FileManager.default.fileExists(atPath: u.path) else { throw HErr("no such file") }
        guard asked || isDocument(u) else { throw HErr("needs_ok") }
        if !open(u) { throw HErr("could not open file") }
    }

    /// Opening it shows it and runs nothing. Judged by what the file is and which app takes it. Its name can say anything.
    private func isDocument(_ u: URL) -> Bool {
        guard let v = try? u.resourceValues(forKeys: [.isDirectoryKey, .isPackageKey, .contentTypeKey]) else { return false }
        if v.isDirectory == true, v.isPackage != true, u.pathExtension.lowercased() != "app" { return true }
        guard let type = v.contentType else { return false }
        if v.isDirectory != true {
            // On a USB disk every file is marked as a program. That can only matter for a text.
            if type.conforms(to: .text), FileManager.default.isExecutableFile(atPath: u.path) { return false }
            guard let f = try? FileHandle(forReadingFrom: u) else { return false }
            defer { try? f.close() }
            let head = [UInt8]((try? f.read(upToCount: 4)) ?? Data())
            if head.starts(with: Array("#!".utf8)) || Opener.programs.contains(head) { return false }
        }
        guard Opener.documents.contains(where: type.conforms(to:)), !Opener.runs.contains(where: type.conforms(to:)),
              !type.identifier.lowercased().contains("macroenabled") else { return false }
        // Without an app macOS asks the user itself.
        return app(u).map { !Opener.runners.contains($0.lowercased()) } ?? true
    }

    private static let documents: [UTType] = [.text, .pdf, .image, .audiovisualContent, .compositeContent, .presentation, .spreadsheet, .rtfd, .epub]
    private static let runs: [UTType] = [.script, .executable, .application, .diskImage]
    /// How a Mac program begins.
    private static let programs: [[UInt8]] = [
        [0xfe, 0xed, 0xfa, 0xce], [0xfe, 0xed, 0xfa, 0xcf], [0xce, 0xfa, 0xed, 0xfe], [0xcf, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe],
        [0xca, 0xfe, 0xba, 0xbf],
    ]
    /// Apps that run what they open, or install it.
    private static let runners: Set<String> = [
        "com.apple.terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty", "net.kovidgoyal.kitty", "dev.warp.warp-stable", "org.alacritty",
        "com.github.wez.wezterm", "com.apple.scripteditor2", "com.apple.automator", "com.apple.shortcuts", "com.apple.installer",
        "com.apple.diskimagemounter", "com.apple.archiveutility", "com.apple.systempreferences", "com.apple.applescriptutility",
    ]
}

/// Executes daemon actions on the Mac and reports back.
@MainActor
final class Actions {
    let daemon: Daemon
    /// For tasks.
    var opener = Opener()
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
    private var last: NSRunningApplication?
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
        daemon.send(["type": "front_app", "name": names.name, "names": names.all, "bundle_id": app.bundleIdentifier as Any? ?? NSNull()])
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
