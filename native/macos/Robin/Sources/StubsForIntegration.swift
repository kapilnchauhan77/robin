import AVFoundation
import CryptoKit
import Foundation

// Stand-ins for the parts that another branch builds (SettingsFile, RulesFile, AgentAlerts, and additions to Daemon, Ears,
// Voice and NotificationWatcher). Delete this file when they are merged.

enum SettingsFile {
    static func rev(_ data: Data) -> String {
        String(SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined().prefix(16))
    }
    static func text(_ url: URL) throws -> (text: String, rev: String)? {
        var st = stat()
        if lstat(url.path, &st) != 0 && errno == ENOENT { return nil }
        let data = try Data(contentsOf: url)
        guard let s = String(validating: data, as: UTF8.self) else { throw CocoaError(.fileReadInapplicableStringEncoding) }
        return (s, rev(data))
    }
    static func read(_ url: URL) throws -> (json: [String: Any], rev: String) {
        guard let (text, rev) = try text(url) else { return ([:], "") }
        guard let json = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any] else { throw CocoaError(.fileReadCorruptFile) }
        return (json, rev)
    }
    static func set(_ key: String, _ value: Any, at url: URL) throws -> String {
        var json = try read(url).json
        json[key] = value
        let data = try JSONSerialization.data(withJSONObject: json, options: [.prettyPrinted, .sortedKeys])
        try write(data, to: url, mode: 0o600)
        return rev(data)
    }
    static func write(_ data: Data, to url: URL, mode: mode_t?) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try data.write(to: url, options: .atomic)
        if let mode { chmod(url.path, mode) }
    }
    @discardableResult
    static func firstRun(at url: URL, support: URL, ambientHelp: Bool?) -> Bool { true }
}

enum RulesFile {
    enum Section: String { case never = "never", askFirst = "ask first", ignoreApps = "ignore apps", quiet = "quiet hours" }
    static func add(_ line: String, to section: Section, in text: String) throws -> String {
        guard !line.contains("\n") else { throw CocoaError(.fileWriteUnknown) }
        return text + "## \(section.rawValue)\n- \(line)\n"
    }
    static func remove(_ item: String, from section: Section, in text: String) -> String {
        text.replacingOccurrences(of: "## \(section.rawValue)\n- \(item)\n", with: "")
    }
    static func setQuiet(old: String?, new: String?, in text: String) throws -> String {
        let without = old.map { remove($0, from: .quiet, in: text) } ?? text
        return try new.map { try add($0, to: .quiet, in: without) } ?? without
    }
}

enum AgentAlerts {
    struct State: Equatable, Sendable { var claude: String, codex: String, canInstall: Bool }
    static func status() async -> State? { nil }
    static func set(_ agent: String, on: Bool) async -> Bool { false }
}

extension Daemon {
    var onDisconnect: (() -> Void)? { get { nil } set {} }
    func restartHelper(done: @escaping (Bool) -> Void) { done(false) }
}

extension Ears {
    var onHeard: ((String) -> Void)? { get { nil } set {} }
    var onLevel: ((Float) -> Void)? { get { nil } set {} }
    func requestMicrophone() {}
}

extension Voice {
    var chosen: String? { get { nil } set {} }
    static func voice(_ identifier: String?) -> AVSpeechSynthesisVoice? { nil }
    func playSample(_ text: String) {}
}

extension NotificationWatcher {
    func stop() {}
}
