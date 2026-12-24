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
/// ~/Library/Logs/Robin/robin.log, kept near 5 MB: at launch and every hour a larger file is copied to robin.1.log and
/// emptied. Lines carry counts and timings, never what was said (only the ROBIN_TRACE flags print text).
enum LogFile {
    nonisolated(unsafe) private static var timer: DispatchSourceTimer?

    /// Copy and empty, never rename: robind holds the same file open in append mode and keeps writing to it.
    static func trim(_ url: URL, over limit: Int = 5_000_000) {
        let fm = FileManager.default
        guard let size = (try? fm.attributesOfItem(atPath: url.path))?[.size] as? Int, size > limit else { return }
        let old = url.deletingLastPathComponent().appendingPathComponent("robin.1.log")
        try? fm.removeItem(at: old)
        try? fm.copyItem(at: url, to: old)
        _ = Darwin.truncate(url.path, 0)
    }

    static func redirectStderr() {
        guard isatty(STDERR_FILENO) == 0 else { return }
        let fm = FileManager.default
        let dir = fm.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Robin")
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("robin.log")
        trim(url)
        let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_APPEND, 0o600)
        guard fd >= 0 else { return }
        dup2(fd, STDERR_FILENO)
        close(fd)
        let hourly = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        hourly.schedule(deadline: .now() + 3600, repeating: 3600)
        hourly.setEventHandler { @Sendable in trim(url) }
        hourly.resume()
        timer = hourly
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

/// An app's name without the invisible format characters that some have (WhatsApp starts with one). robind compares names,
/// so every name it gets from the app or from the settings window is one of these.
func plainName(_ s: String) -> String {
    String(String.UnicodeScalarView(s.unicodeScalars.filter { $0.properties.generalCategory != .format })).trimmingCharacters(in: .whitespaces)
}

/// The same name, whatever its case and its invisible characters.
func sameName(_ a: String, _ b: String) -> Bool { plainName(a).caseInsensitiveCompare(plainName(b)) == .orderedSame }

struct Flags {
    var audioFile: String?
    var exitAfter: Double?
    var noDaemon = false
    /// Test mode: this image stands in for the screen in `capture_screen` (no Screen Recording needed).
    var screenImage: String?

    /// A run with test audio, a test screen, or a robind that is not the user's: none of the user's files is read or
    /// written, and no window opens by itself.
    var testRun: Bool { audioFile != nil || screenImage != nil || noDaemon || ProcessInfo.processInfo.environment["ROBIN_SOCKET"] != nil }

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
