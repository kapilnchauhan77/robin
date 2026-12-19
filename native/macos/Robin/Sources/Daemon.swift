import Foundation

/// Parsed JSON handed from the read thread to the main queue; never mutated after creation.
private struct MessageBox: @unchecked Sendable { let value: [String: Any]; init(_ v: [String: Any]) { value = v } }

/// Link to robind: spawns it, connects to its Unix socket, length-prefixed JSON both ways.
final class Daemon: @unchecked Sendable {
    var onMessage: (([String: Any]) -> Void)?
    var onConnect: (() -> Void)?
    /// Every transcript message sent (any thread), for the live display in the presence mark.
    var onTranscriptSent: ((String) -> Void)?

    private let path = socketPath()
    private let lock = NSLock()
    private var fd: Int32 = -1
    private var quitting = false
    private var process: Process?
    private let writeLock = NSLock()          // held while writing to a socket, so close never races a write
    private let sendQueue = DispatchQueue(label: "robin.daemon.send")
    private var pending = 0                   // frames queued but not yet written (guarded by lock)
    private var dropped = 0                   // frames dropped because the socket was down or the queue was full

    func start(spawn: Bool) {
        if spawn { spawnDaemon() }
        Thread.detachNewThread { [self] in connectLoop() }
    }

    // MARK: process

    private func spawnDaemon() {
        let url = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/robind")
        guard FileManager.default.isExecutableFile(atPath: url.path) else {
            log("robind not in bundle, assuming one is running")
            return
        }
        let p = Process()
        p.executableURL = url
        p.terminationHandler = { [weak self] proc in
            guard let self else { return }
            self.lock.lock(); let q = self.quitting; self.lock.unlock()
            log("robind exited (\(proc.terminationStatus))")
            if !q { DispatchQueue.global().asyncAfter(deadline: .now() + 1.0) { self.spawnDaemon() } }
        }
        do { try p.run(); lock.lock(); process = p; lock.unlock(); log("robind started pid \(p.processIdentifier)") }
        catch { log("robind spawn failed: \(error.localizedDescription)") }
    }

    func shutdown() {
        lock.lock()
        quitting = true
        let p = process
        // Unblock the read loop and any writer. The connect loop owns close().
        if fd >= 0 { _ = Darwin.shutdown(fd, SHUT_RDWR) }
        lock.unlock()
        if let p, p.isRunning { p.terminate(); p.waitUntilExit() }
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
            lock.lock(); fd = s; lock.unlock()
            log("connected")
            send(["type": "hello", "version": "0.1.0", "pid": Int(getpid())])
            DispatchQueue.main.async { self.onConnect?() }
            readLoop(s)
            lock.lock(); if fd == s { fd = -1 }; lock.unlock()
            _ = Darwin.shutdown(s, SHUT_RDWR)
            writeLock.lock(); close(s); writeLock.unlock()
            log("disconnected")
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
                let box = MessageBox(obj)
                DispatchQueue.main.async { self.onMessage?(box.value) }
            }
        }
    }

    /// Thread-safe and never blocks the caller: encodes here, writes on a private serial queue.
    /// Dropped (and counted) when the socket is down or the backlog is large.
    func send(_ obj: [String: Any]) {
        if obj["type"] as? String == "transcript", let t = obj["text"] as? String { onTranscriptSent?(t) }
        guard let body = try? JSONSerialization.data(withJSONObject: obj) else { return }
        var out = Data()
        let n = UInt32(body.count)
        out.append(contentsOf: [UInt8(n >> 24 & 255), UInt8(n >> 16 & 255), UInt8(n >> 8 & 255), UInt8(n & 255)])
        out.append(body)
        let frame = out
        lock.lock()
        if fd < 0 || pending >= 512 {
            dropped += 1
            let d = dropped
            lock.unlock()
            if d == 1 || d % 100 == 0 { log("dropped \(d) message(s): daemon not reachable") }
            return
        }
        pending += 1
        lock.unlock()
        sendQueue.async { [self] in
            writeLock.lock()
            lock.lock(); let s = fd; lock.unlock()   // read under writeLock so close() cannot slip in between
            var ok = s >= 0
            var off = 0
            while ok && off < frame.count {
                let w = frame.withUnsafeBytes { write(s, $0.baseAddress! + off, frame.count - off) }
                if w <= 0 { ok = false } else { off += w }
            }
            writeLock.unlock()
            lock.lock(); pending -= 1; if !ok { dropped += 1 }; lock.unlock()
        }
    }
}
