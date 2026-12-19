import Foundation

func nowMs() -> Double { Date().timeIntervalSince1970 * 1000.0 }

func log(_ s: String) {
    FileHandle.standardError.write(Data(("[robin] " + s + "\n").utf8))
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
