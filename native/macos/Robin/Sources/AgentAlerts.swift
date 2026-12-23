import Foundation

/// The hook that tells Robin when a Claude Code or Codex session waits or finishes. Robin's own `robin-hook` edits those
/// apps' files. What it prints can hold parts of them, so only its exit code and its one status line are used.
enum AgentAlerts {
    struct State: Equatable, Sendable {
        /// "on", "off" or "unreadable".
        var claude: String
        var codex: String
        /// Robin is in a place that stays, so the hook can point to it.
        var canInstall: Bool
    }

    /// nil when the state can't be told.
    static func status() async -> State? {
        guard let out = await run(["status", "--json"]),
              let m = (try? JSONSerialization.jsonObject(with: out)) as? [String: Any],
              let claude = m["claude"] as? String, let codex = m["codex"] as? String, let can = m["can_install"] as? Bool,
              [claude, codex].allSatisfy({ ["on", "off", "unreadable"].contains($0) }) else { return nil }
        return State(claude: claude, codex: codex, canInstall: can)
    }

    /// `agent`: "claude" or "codex". True when its file is as asked afterwards.
    static func set(_ agent: String, on: Bool) async -> Bool {
        let ok = await run([on ? "install" : "uninstall", "--only", agent]) != nil
        log("agent alerts \(agent) on=\(on) ok=\(ok)")
        return ok
    }

    /// The first 4 KB of what it printed, or nil when it failed or took over 10 s.
    private static func run(_ args: [String]) async -> Data? {
        await withCheckedContinuation { done in
            let p = Process(), out = Pipe()
            p.executableURL = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/robin-hook")
            p.arguments = args
            p.standardInput = FileHandle.nullDevice
            p.standardOutput = args[0] == "status" ? out : FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            p.terminationHandler = { p in
                guard p.terminationReason == .exit, p.terminationStatus == 0 else { return done.resume(returning: nil) }
                // Never waits: a child of it could still hold the pipe open.
                let fd = out.fileHandleForReading.fileDescriptor
                _ = fcntl(fd, F_SETFL, O_NONBLOCK)
                var buf = [UInt8](repeating: 0, count: 4096)
                let n = read(fd, &buf, buf.count)
                done.resume(returning: Data(buf.prefix(max(0, n))))
            }
            do { try p.run() } catch { return done.resume(returning: nil) }
            DispatchQueue.global().asyncAfter(deadline: .now() + 10) { if p.isRunning { p.terminate() } }
        }
    }
}
