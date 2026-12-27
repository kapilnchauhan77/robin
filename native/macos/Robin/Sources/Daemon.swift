import Foundation

/// Parsed JSON handed from the read thread to the main queue; never mutated after creation.
private struct MessageBox: @unchecked Sendable { let value: [String: Any]; init(_ v: [String: Any]) { value = v } }

/// One call of `restartHelper`. `over` is used on the main queue only.
private final class HelperRestart: @unchecked Sendable {
    private let done: (Bool) -> Void
    private var over = false
    init(_ done: @escaping (Bool) -> Void) { self.done = done }
    func finish(_ ok: Bool) {
        DispatchQueue.main.async { [self] in if !over { over = true; done(ok) } }
    }
}

/// Link to robind: spawns it, connects to its Unix socket, length-prefixed JSON both ways.
final class Daemon: @unchecked Sendable {
    var onMessage: (([String: Any]) -> Void)?
    var onConnect: (() -> Void)?
    /// The connection ended (main queue). `onConnect` follows when robind is back.
    var onDisconnect: (() -> Void)?
    /// Every transcript message sent (any thread), for the live display in the presence mark.
    var onTranscriptSent: ((String) -> Void)?
    /// Something said to Robin was not heard whole, or did not reach a robind that runs (main queue).
    var onNotHeard: (() -> Void)?
    /// robind keeps failing to start: shown to the user (main queue).
    var onStuck: ((String) -> Void)?
    static let stuckText = "Helper is stuck. Quit and reopen Robin."  // the mark shows 40 characters

    private let path = socketPath()
    private let lock = NSLock()
    private var fd: Int32 = -1
    private var connection = 0
    private var speechBoundary = 0
    private var heldBoundary = 0
    private var refinementBoundary = 0
    private var quitting = false
    private var process: Process?
    private let writeLock = NSLock()          // held while writing to a socket, so close never races a write
    private let sendQueue = DispatchQueue(label: "robin.daemon.send")
    private var pending = 0                   // frames queued but not yet written (guarded by lock)
    private var dropped = 0                   // frames dropped because the socket was down or the queue was full
    private var commandLost = false           // one of them was said to Robin (guarded by lock)
    // Which order robind took and gave no sign of yet (all guarded by lock).
    private var utterance = 0                 // of the last transcript message
    private var utteranceAt = 0.0             // ms: its first message was sent
    private var answeredAt = 0.0              // ms: the last message that can be an answer came
    private var unansweredAt: Double?         // ms: an order was written, and nothing came since its first message
    private var actedAt = 0.0                 // ms: robind opened or quit something
    static let unansweredMaxMs = 20_000.0     // one older than this was ignored, not lost
    private var spawned = false               // this app starts robind (not --no-daemon)
    private var failures = 0                  // robind starts in a row that ended within 10 s (guarded by lock)
    private var nextStart: DispatchWorkItem?  // the planned start of robind, while none runs (used on supervise)
    private var restarting = false            // the next exit is one we asked for (used on supervise)
    private var stopped: [HelperRestart] = [] // their robind is stopped, the next is not started yet (used on supervise)
    private var started: [HelperRestart] = [] // the next connection is to the new robind (guarded by lock)
    private var activeHandsTask = false      // connection-scoped, guarded by lock
    private var speakingUntil = 0.0           // ms: Robin's voice is playing, or stopped less than 1500 ms ago (guarded by lock)
    private let supervise = DispatchQueue(label: "robin.daemon.supervise")
    /// robind writes its pid here once it holds the lock.
    private var lockPath: String { (path as NSString).deletingLastPathComponent + "/robind.lock" }

    func start(spawn: Bool) {
        spawned = spawn
        if spawn { supervise.async { [self] in spawnDaemon() } }
        Thread.detachNewThread { [self] in connectLoop() }
    }

    // MARK: process

    /// Stops robind and starts it again at once. `done` (main queue) says whether the app is connected to the new one
    /// within `timeout`. A start that comes later is still made and shows as a connection.
    func restartHelper(timeout: TimeInterval = 15, done: @escaping (Bool) -> Void) {
        let r = HelperRestart(done)
        supervise.async { [self] in
            lock.lock(); let running = process != nil, q = quitting; lock.unlock()
            // Not ours to start (--no-daemon), or Robin is quitting.
            guard !q, running || nextStart != nil else { return r.finish(false) }
            stopped.append(r)
            // Its exit starts the next one (daemonExited), so there are never two. While robind keeps failing none runs:
            // then the planned start comes now.
            if running { restarting = true; stopOtherDaemons(except: nil) } else { planStart(after: 0) }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { r.finish(false) }
    }

    /// Runs on `supervise`. Takes the place of a start planned before.
    private func planStart(after pause: TimeInterval) {
        nextStart?.cancel()
        let w = DispatchWorkItem { [self] in nextStart = nil; spawnDaemon() }
        nextStart = w
        supervise.asyncAfter(deadline: .now() + pause, execute: w)
    }

    /// Runs on `supervise`.
    private func spawnDaemon() {
        lock.lock(); let q = quitting; lock.unlock()
        if q { return }
        let url = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/robind")
        guard FileManager.default.isExecutableFile(atPath: url.path) else {
            log("robind not in bundle, assuming one is running")
            return
        }
        let p = Process()
        p.executableURL = url
        if let s = ProcessInfo.processInfo.environment["ROBIN_SOCKET"], !s.isEmpty {
            // A test copy: its own socket, lock and audit next to each other.
            p.arguments = ["--socket", s, "--audit", (s as NSString).deletingLastPathComponent + "/audit.jsonl"]
        }
        let began = Date()
        p.terminationHandler = { [weak self] proc in
            guard let self else { return }
            let status = proc.terminationStatus
            self.supervise.async { self.daemonExited(status: status, ran: Date().timeIntervalSince(began)) }
        }
        // Before the start: the connection can come before `run` returns.
        lock.lock(); started += stopped; lock.unlock()
        stopped = []
        do {
            try p.run()
            lock.lock(); process = p; lock.unlock()
            log("robind started pid \(p.processIdentifier)")
        }
        catch { log("robind spawn failed: \(error.localizedDescription)"); daemonExited(status: -1, ran: 0) }
    }

    /// Runs on `supervise`. Status 2: another robind holds the lock (an old one that outlived its app). It is stopped
    /// and ours starts. Any exit is retried with a growing pause, and once a minute after 3 failures in a row. The exit
    /// `restartHelper` asked for is no failure and needs no pause.
    private func daemonExited(status: Int32, ran: TimeInterval) {
        lock.lock()
        let q = quitting
        process = nil
        if ran >= 10 { failures = 0 }
        if !restarting { failures += 1 }
        let n = failures
        lock.unlock()
        log("robind exited (\(status))")
        if q { return }
        if restarting { restarting = false; planStart(after: 0); return }
        if n > 3 {
            // Keep trying slowly: a full disk or a stuck Keychain can clear on its own.
            log("robind keeps failing, next try in 60 s")
            DispatchQueue.main.async { self.onStuck?(Daemon.stuckText) }
            planStart(after: 60)
            return
        }
        if status == 2 { stopOtherDaemons(except: nil) }
        let pause = status == 2 ? 0.2 : pow(2.0, Double(n - 1))
        planStart(after: pause)
    }

    /// The robind holding this socket's lock, by the pid it wrote there, or by whoever has the file open (a robind
    /// too old to write its pid). Only processes whose executable is named robind count.
    private func lockHolders() -> [pid_t] {
        var pids: [pid_t] = []
        if let s = try? String(contentsOfFile: lockPath, encoding: .utf8), let p = pid_t(s.trimmingCharacters(in: .whitespacesAndNewlines)) {
            pids = [p]
        } else {
            let lsof = Process()
            let out = Pipe()
            lsof.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
            lsof.arguments = ["-t", "--", lockPath]
            lsof.standardOutput = out
            lsof.standardError = FileHandle.nullDevice
            if (try? lsof.run()) != nil {
                lsof.waitUntilExit()
                let text = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
                pids = text.split(separator: "\n").compactMap { pid_t($0.trimmingCharacters(in: .whitespaces)) }
            }
        }
        return pids.filter { $0 > 0 && $0 != getpid() && Daemon.isRobind($0) }
    }

    private static func isRobind(_ pid: pid_t) -> Bool {
        var buf = [UInt8](repeating: 0, count: 4096)
        let n = buf.withUnsafeMutableBytes { proc_pidpath(pid, $0.baseAddress, UInt32($0.count)) }
        guard n > 0 else { return false }
        return (String(decoding: buf[..<Int(n)], as: UTF8.self) as NSString).lastPathComponent == "robind"
    }

    /// Stops every robind on this socket (ours and any old one): SIGTERM, up to 5 s to save and exit, then SIGKILL.
    private func stopOtherDaemons(except keep: pid_t?) {
        lock.lock(); let own = process; lock.unlock()
        var pids = Set(lockHolders())
        if let own, own.isRunning { pids.insert(own.processIdentifier) }
        if let keep { pids.remove(keep) }
        if pids.isEmpty { return }
        for p in pids { log("stopping robind pid \(p)"); kill(p, SIGTERM) }
        let deadline = Date().addingTimeInterval(5)
        while Date() < deadline && pids.contains(where: { kill($0, 0) == 0 }) { Thread.sleep(forTimeInterval: 0.05) }
        for p in pids where kill(p, 0) == 0 { log("robind pid \(p) did not stop, killing it"); kill(p, SIGKILL) }
        let hard = Date().addingTimeInterval(1)
        while Date() < hard && pids.contains(where: { kill($0, 0) == 0 }) { Thread.sleep(forTimeInterval: 0.05) }
    }

    /// Quit and "Robin, restart": robind (found through its lock) stops and has exited before this returns.
    func shutdown() {
        lock.lock()
        quitting = true
        // Unblock the read loop and any writer. The connect loop owns close().
        if fd >= 0 { _ = Darwin.shutdown(fd, SHUT_RDWR) }
        lock.unlock()
        if spawned { stopOtherDaemons(except: nil) }
    }

    // MARK: socket

    private func connectOnce() -> Int32 {
        let s = socket(AF_UNIX, SOCK_STREAM, 0)
        if s < 0 { return -1 }
        var one: Int32 = 1
        setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        let cap = MemoryLayout.size(ofValue: addr.sun_path)
        guard bytes.count < cap else { log("socket path too long"); close(s); return -1 }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            for (i, b) in bytes.enumerated() { raw[i] = b }
            raw[bytes.count] = 0
        }
        let rc = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(s, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if rc != 0 { close(s); return -1 }
        return s
    }

    private func connectLoop() {
        var backoff = 0.1
        while true {
            lock.lock(); let q = quitting; lock.unlock()
            if q { return }
            let s = connectOnce()
            if s < 0 { Thread.sleep(forTimeInterval: backoff); backoff = min(backoff * 2, 2.0); continue }
            backoff = 0.1
            lock.lock(); fd = s; connection += 1; activeHandsTask = false; let back = started; started = []; lock.unlock()
            log("connected")
            send(["type": "hello", "version": appVersion(), "pid": Int(getpid())])
            DispatchQueue.main.async { self.onConnect?() }
            for r in back { r.finish(true) }
            readLoop(s)
            lock.lock()
            if fd == s { fd = -1 }
            if let t = unansweredAt, nowMs() - t < Daemon.unansweredMaxMs { commandLost = true }
            unansweredAt = nil
            lock.unlock()
            _ = Darwin.shutdown(s, SHUT_RDWR)
            writeLock.lock(); close(s); writeLock.unlock()
            log("disconnected")
            DispatchQueue.main.async { self.onDisconnect?() }
        }
    }

    private func readExact(_ s: Int32, _ n: Int) -> Data? {
        var buf = [UInt8](repeating: 0, count: n)
        var got = 0
        while got < n {
            let r = buf.withUnsafeMutableBytes { read(s, $0.baseAddress! + got, n - got) }
            if r <= 0 { return nil }
            got += r
        }
        return Data(buf)
    }

    private func readLoop(_ s: Int32) {
        while true {
            guard let h = readExact(s, 4) else { return }
            let len = h.reduce(0) { ($0 << 8) | Int($1) }
            if len > 1_048_576 { return }
            guard let body = len == 0 ? Data() : readExact(s, len) else { return }
            if let obj = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] {
                if let kind = obj["type"] as? String, kind == "choice_card" || kind == "dismiss_choice" {
                    lock.withLock { speechBoundary += 1 }
                }
                if obj["type"] as? String == "task_state", let task = TaskState(obj) {
                    lock.withLock {
                        activeHandsTask = task.phase == .working || task.phase == .pausedShort || task.phase == .paused
                    }
                }
                if obj["type"] as? String == "action" { lock.withLock { actedAt = nowMs() } }
                if Daemon.answers(obj) { lock.withLock { answeredAt = nowMs(); unansweredAt = nil } }
                let box = MessageBox(obj)
                DispatchQueue.main.async { self.onMessage?(box.value) }
            }
        }
    }

    /// Not what robind sends without being asked: the settings, and the quiet look at the window in front.
    private static func answers(_ m: [String: Any]) -> Bool {
        switch m["type"] as? String ?? "" {
        case "settings_state", "rule_checked", "people_names", "settings_done": false
        case "capture_screen": m["ax_only"] as? Bool != true
        default: true
        }
    }

    /// Robin's voice started (`on`) or ended: transcripts carry `speaking: true` while it plays and for 1500 ms after.
    /// The recogniser finalises an utterance 400 to 1000 ms after quiet, plus its own latency, so the tail covers the
    /// final of an echo that began during the speech (robind also drops later parts of a flagged utterance).
    func setSpeaking(_ on: Bool) {
        lock.withLock {
            speakingUntil = on ? .infinity : nowMs() + 1500
            if on { speechBoundary += 1 }
        }
    }

    /// Audio that arrives now can hold Robin's voice. 500 ms after it, not 1500: that is for the text, which comes later
    /// than the audio, and here it would cut off a quick answer.
    var voiceInRoom: Bool { lock.lock(); defer { lock.unlock() }; return nowMs() < speakingUntil - 1000 }

    struct SpeechContext: Equatable, Sendable {
        let connection: Int
        let boundary: Int
        var heldBoundary: Int? = nil
        var refinementBoundary: Int? = nil
    }

    // Called with the lock held, both at enqueue and just before writing.
    private func matches(_ speech: SpeechContext) -> Bool {
        speech.connection == connection && speech.boundary == speechBoundary &&
            (speech.heldBoundary == nil || speech.heldBoundary == heldBoundary) &&
            (speech.refinementBoundary == nil || speech.refinementBoundary == refinementBoundary)
    }

    static let heldFinalWindowMs = 3000.0

    var heldSpeechContext: SpeechContext? {
        lock.withLock {
            guard fd >= 0, nowMs() >= speakingUntil else { return nil }
            return SpeechContext(connection: connection, boundary: speechBoundary, heldBoundary: heldBoundary)
        }
    }

    func cancelHeldSpeech() { lock.withLock { heldBoundary += 1 } }

    var speechContext: SpeechContext? {
        lock.withLock { fd >= 0 ? SpeechContext(connection: connection, boundary: speechBoundary) : nil }
    }

    var refinementContext: (context: SpeechContext, activeTask: Bool)? {
        lock.withLock {
            guard fd >= 0, nowMs() >= speakingUntil else { return nil }
            return (SpeechContext(connection: connection, boundary: speechBoundary, refinementBoundary: refinementBoundary),
                    activeHandsTask)
        }
    }

    func cancelRefinement() { lock.withLock { refinementBoundary += 1 } }

    var currentConnection: Int? { lock.withLock { fd >= 0 ? connection : nil } }

    var connected: Bool { lock.withLock { fd >= 0 } }

    /// robind ran the order of this utterance, which it does on a pause for something to open.
    func acted(on u: Int) -> Bool { lock.withLock { utterance == u && actedAt >= utteranceAt } }

    /// Tells the user to say it again.
    func notHeard() { DispatchQueue.main.async { self.onNotHeard?() } }

    /// Something said to Robin did not reach robind since the last call, or robind ended before it gave a sign of it: the
    /// user has to say it again.
    func takeLostCommand() -> Bool { lock.withLock { defer { commandLost = false }; return commandLost } }

    enum SendResult: Equatable { case dropped, queued, refining }

    /// Thread-safe and never blocks the caller: encodes here, writes on a private serial queue.
    /// Dropped (and counted) when the socket is down or the backlog is large.
    @discardableResult
    func send(_ message: [String: Any], connection expected: Int? = nil, speech: SpeechContext? = nil,
              correctionDeadline: Double? = nil) -> SendResult {
        let type = message["type"] as? String
        let held = type == "held_transcript"
        if type == "transcript_better" {
            guard let expected, let correctionDeadline, expected == currentConnection,
                  nowMs() < correctionDeadline else { return .dropped }
            if message["text"] as? String != "" {
                guard let speech, speech == refinementContext?.context else { return .dropped }
            }
        }
        let heldUntil: Double?
        if held {
            guard let speech, speech.heldBoundary != nil, speech == heldSpeechContext,
                  message["final"] as? Bool == true, (message["utterance"] as? Int ?? 0) > 0,
                  let end = message["t_speech_end"] as? Double, let heard = message["t_heard"] as? Double,
                  end.isFinite, end <= heard, heard <= nowMs(), nowMs() <= end + Self.heldFinalWindowMs else { return .dropped }
            heldUntil = end + Self.heldFinalWindowMs
        } else {
            heldUntil = nil
            if let expected, expected != currentConnection { return .dropped }
            if type != "transcript_better", let speech, speech != speechContext { return .dropped }
        }
        let interrupted = type == "choice" || (type == "task" && message["do"] as? String == "stop") ||
            (type == "user_input" && message["kind"] as? String == "esc")
        if interrupted || type == "front_app" || type == "bar" { cancelHeldSpeech() }
        if interrupted { cancelRefinement() }

        var obj = message
        let text = obj["text"] as? String
        if type == "transcript" || held {
            if !held, let text { onTranscriptSent?(text) }
            lock.lock()
            let speaking = nowMs() < speakingUntil
            if let u = obj["utterance"] as? Int, u != utterance { utterance = u; utteranceAt = nowMs() }
            lock.unlock()
            if speaking {
                obj["speaking"] = true
                obj["refining"] = nil
            }
        }
        guard let body = try? JSONSerialization.data(withJSONObject: obj) else { return .dropped }
        // Something said to Robin, whole.
        let command = held || (type == "transcript" && obj["final"] as? Bool == true && Ears.toRobin(text ?? "") != nil)
        var out = Data()
        let n = UInt32(body.count)
        out.append(contentsOf: [UInt8(n >> 24 & 255), UInt8(n >> 16 & 255), UInt8(n >> 8 & 255), UInt8(n & 255)])
        out.append(body)
        let frame = out
        lock.lock()
        if let heldUntil, speech.map(matches) != true || nowMs() > heldUntil || nowMs() < speakingUntil {
            lock.unlock()
            return .dropped
        }
        if fd < 0 || expected.map({ $0 != connection }) == true ||
            speech.map({ !matches($0) }) == true || pending >= 512 {
            dropped += 1
            // robind runs, but does not read: no new connection comes that would tell the user.
            if command { if fd < 0 { commandLost = true } else { notHeard() } }
            let d = dropped
            lock.unlock()
            if d == 1 || d % 100 == 0 { log("dropped \(d) message(s): daemon not reachable") }
            return .dropped
        }
        pending += 1
        let began = utteranceAt, queuedFor = connection
        lock.unlock()
        sendQueue.async { [self] in
            writeLock.lock()
            let (s, obsolete) = lock.withLock {
                let contextChanged = speech.map { !matches($0) } ?? false
                let heldObsolete = heldUntil.map { contextChanged || nowMs() > $0 || nowMs() < speakingUntil } ?? false
                let correctionObsolete = correctionDeadline.map {
                    nowMs() >= $0 || (speech != nil && nowMs() < speakingUntil)
                } ?? false
                let obsolete = heldObsolete || correctionObsolete
                return (queuedFor == connection && !contextChanged && !obsolete ? fd : -1, obsolete)
            }
            var ok = s >= 0
            var off = 0
            while ok && off < frame.count {
                let w = frame.withUnsafeBytes { write(s, $0.baseAddress! + off, frame.count - off) }
                if w <= 0 { ok = false } else { off += w }
            }
            writeLock.unlock()
            lock.lock()
            pending -= 1
            if !ok && !obsolete { dropped += 1; if command { commandLost = true } }
            // The connection can have ended since the write: then the same.
            else if ok, command, answeredAt < began { if fd == s { unansweredAt = nowMs() } else { commandLost = true } }
            lock.unlock()
            if held, ok, let text { onTranscriptSent?(text) }
        }
        return obj["refining"] == nil ? .queued : .refining
    }
}
