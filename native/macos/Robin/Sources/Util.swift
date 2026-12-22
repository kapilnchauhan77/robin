import Foundation

func nowMs() -> Double { Date().timeIntervalSince1970 * 1000.0 }

private let logClock: DateFormatter = {
    let f = DateFormatter()
    f.dateFormat = "yyyy-MM-dd HH:mm:ss.SSS"
    return f
}()

func log(_ s: String) {
    let line = Array("\(logClock.string(from: Date())) [robin] \(s)\n".utf8)
    // Not FileHandle: its write raises an exception when the disk is full, which ends the app. A lost line does not.
    _ = Darwin.write(STDERR_FILENO, line, line.count)
}

/// Started from Finder or `open`, stderr goes nowhere. Then it goes (ours, and robind's, which inherits it) to
/// ~/Library/Logs/Robin/robin.log, kept under 5 MB by moving it to robin.1.log at launch. Lines carry counts and
/// timings, never what was said (only the ROBIN_TRACE flags print text).
enum LogFile {
    static func redirectStderr() {
        guard isatty(STDERR_FILENO) == 0 else { return }
        let fm = FileManager.default
        let dir = fm.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Robin")
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("robin.log")
        if let size = (try? fm.attributesOfItem(atPath: url.path))?[.size] as? Int, size > 5_000_000 {
            let old = dir.appendingPathComponent("robin.1.log")
            try? fm.removeItem(at: old)
            try? fm.moveItem(at: url, to: old)
        }
        let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_APPEND, 0o600)
        guard fd >= 0 else { return }
        dup2(fd, STDERR_FILENO)
        close(fd)
        log("Robin started version=\(appVersion())")
    }
}

/// "0.1.0 (412 27794fb)": the version, then the build number and git revision scripts/build.sh wrote.
func appVersion() -> String {
    func key(_ k: String) -> String { Bundle.main.object(forInfoDictionaryKey: k) as? String ?? "?" }
    return "\(key("CFBundleShortVersionString")) (\(key("CFBundleVersion")) \(key("RobinRevision")))"
}

func wordCount(_ s: String) -> Int {
    s.split(whereSeparator: { $0.isWhitespace }).count
}

struct Flags {
    var audioFile: String?
    var exitAfter: Double?
    var noDaemon = false
    /// Test mode: this image stands in for the screen in `capture_screen` (no Screen Recording needed).
    var screenImage: String?

    static func parse() -> Flags {
        var f = Flags()
        let a = CommandLine.arguments
        var i = 1
        while i < a.count {
            switch a[i] {
            case "--audio-file": if i + 1 < a.count { f.audioFile = a[i + 1]; i += 1 }
            case "--exit-after": if i + 1 < a.count { f.exitAfter = Double(a[i + 1]); i += 1 }
            case "--no-daemon": f.noDaemon = true
            case "--screen-image": if i + 1 < a.count { f.screenImage = a[i + 1]; i += 1 }
            default: break
            }
            i += 1
        }
        return f
    }
}

func supportDir() -> URL {
    FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("Robin", isDirectory: true)
}

func socketPath() -> String {
    if let p = ProcessInfo.processInfo.environment["ROBIN_SOCKET"], !p.isEmpty { return p }
    return supportDir().appendingPathComponent("robind.sock").path
}
