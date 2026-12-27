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
