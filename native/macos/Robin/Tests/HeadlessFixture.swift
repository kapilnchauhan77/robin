// These types stand in for the GUI startup dependencies of RobinMain.
struct SettingsFixture {
    static func parse(_ arguments: [String]) -> SettingsFixture? { nil }
    func run() { fatalError("Unexpected fixture startup") }
}

struct Flags {
    static func parse() -> Flags { Flags() }
    var testRun: Bool { false }
}

enum LogFile {
    static func redirectStderr() { print("fixture log startup") }
}

@MainActor
final class NSApplication {
    static let shared = NSApplication()
    var delegate: AppController?
    enum Policy { case accessory }
    func setActivationPolicy(_ policy: Policy) {}
    func run() { print("fixture GUI startup") }
}

final class AppController {}

#if ROBIN_PACKAGED_VOICE_BENCH
import Foundation

// Stand in for the OS capability and speech model. The entry, CLI and scorer are real.
enum TranscribeBench {
    static func packagedSpeech() -> Bench.Speech? {
        guard ProcessInfo.processInfo.environment["ROBIN_FIXTURE_NO_SPEECH"] != "1" else { return nil }
        return Bench.Speech(
            installed: { ["en-US", "de-DE"] },
            transcribe: { _, locale in
                locale.identifier(.bcp47) == "de-DE" ? "fixture-private one" : "one"
            }
        )
    }
}
#endif
