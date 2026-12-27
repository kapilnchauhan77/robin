import AppKit
import ApplicationServices
import AVFoundation
import Combine
import EventKit

// MARK: what robind says (docs/PROTOCOL.md, `settings_state`)

enum AIName: String, Decodable, CaseIterable, Sendable {
    case codex, claude
    var title: String { self == .codex ? "Codex" : "Claude" }
    /// Written, but the robind that runs was started with the other one.
    var didNotRestart: String { "\(title) is picked, but Robin didn’t restart." }
}

enum AIState: String, Decodable, Sendable {
    case notInstalled = "not_installed", signingIn = "signing_in", checking, signedOut = "signed_out", apiKey = "api_key"
    case outOfSync = "out_of_sync", limit, offline, failed, unknown, ready

    /// A state this app doesn't know yet is `unknown`: one new word must not hide the rest of the message.
    init(from d: Decoder) throws {
        self = AIState(rawValue: try d.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

struct FileState: Decodable, Equatable, Sendable {
    var state: String
    var inUse: String
    var rev: String
    var ok: Bool { state == "ok" }
    var broken: Bool { state != "ok" && state != "missing" }
    /// robind uses the version with this `rev`, as it is on the disk.
    func confirms(_ r: String) -> Bool { ok && rev == r }
}

struct SettingsState: Decodable, Equatable, Sendable {
    struct Val<T: Decodable & Equatable & Sendable>: Decodable, Equatable, Sendable {
        var value: T
        var source: String
        var problem: String?
    }
    struct Values: Decodable, Equatable, Sendable {
        var brain: Val<String>
        var speakAnswers: Val<Bool>
        var voice: Val<String?>
        var ambientHelp: Val<Bool>
        var notificationSummaries: Val<Bool>
        var rememberPeople: Val<Bool>
        /// The other keys of settings.json, by what the message calls them. Empty from a robind that has none of them.
        var newer: [SettingKey: Val<SettingValue>] = [:]

        private enum CodingKeys: String, CodingKey { case brain, speakAnswers, voice, ambientHelp, notificationSummaries, rememberPeople }
        private struct Name: CodingKey {
            var stringValue: String
            var intValue: Int? { nil }
            init(stringValue s: String) { stringValue = s }
            init?(intValue: Int) { nil }
        }

        init(from d: Decoder) throws {
            let c = try d.container(keyedBy: CodingKeys.self)
            brain = try c.decode(Val<String>.self, forKey: .brain)
            speakAnswers = try c.decode(Val<Bool>.self, forKey: .speakAnswers)
            voice = try c.decode(Val<String?>.self, forKey: .voice)
            ambientHelp = try c.decode(Val<Bool>.self, forKey: .ambientHelp)
            notificationSummaries = try c.decode(Val<Bool>.self, forKey: .notificationSummaries)
            rememberPeople = try c.decode(Val<Bool>.self, forKey: .rememberPeople)
            let all = try d.container(keyedBy: Name.self)
            for k in SettingKey.allCases where CodingKeys(rawValue: Values.camel(k.rawValue)) == nil {
                newer[k] = try? all.decodeIfPresent(Val<SettingValue>.self, forKey: Name(stringValue: Values.camel(k.rawValue)))
            }
        }

        /// The key as the decoder's `convertFromSnakeCase` hands it over.
        private static func camel(_ s: String) -> String {
            let p = s.split(separator: "_").map(String.init)
            return p[0] + p.dropFirst().map(\.capitalized).joined()
        }
    }
    /// The pick for one role, and `provider/model` that runs. nil: Automatic, and none can be asked.
    struct Model: Decodable, Equatable, Sendable {
        var value: String?
        var source: String, problem: String?, active: String?
    }
    struct Models: Decodable, Equatable, Sendable { var hands: Model, answers: Model, drawing: Model }
    /// A row of the model picker. `why`: a state of `ai`, or a provider's code. `roles`: `hands`, `answers`, `drawing`.
    struct Choice: Decodable, Equatable, Sendable {
        var value: String?
        var name: String, note: String, group: String, ready: Bool, why: String?, roles: [String]
    }
    /// `state`: `ready` or a provider's code. `place`: `this_mac`, `network` or `internet`.
    struct Provider: Decodable, Equatable, Sendable {
        var id: String, state: String, hasKey: Bool, origin: String?, approved: Bool, place: String?, tested: Bool
        private enum CodingKeys: String, CodingKey { case id, state, hasKey, origin, approved, place = "where", tested }
    }
    struct AI: Decodable, Equatable, Sendable {
        struct One: Decodable, Equatable, Sendable { var state: AIState }
        var answering: String
        /// robind asks the other one when the picked one can't answer. nil: an older robind, which doesn't say.
        var fallback: Bool?
        var codex: One
        var claude: One
    }
    struct Connectors: Decodable, Equatable, Sendable {
        struct Server: Decodable, Equatable, Sendable { var name: String, state: String, tools: Int }
        var state: String
        var skipped: Int
        var servers: [Server]
    }
    struct Rules: Decodable, Equatable, Sendable {
        /// `cut`: `text` is only the start of the line in the file. nil: it is not, or an older robind, which doesn't say.
        struct Rule: Decodable, Hashable, Sendable {
            var text: String, words: [String], app: String?, cut: Bool? = nil

            /// The one that `RulesEdit.remove` means. Two lines can have the same start.
            func isLine(_ t: String, cut c: Bool?) -> Bool { text == t && (c == nil || c == (cut ?? false)) }
        }
        struct Quiet: Decodable, Equatable, Sendable { var text: String, start: Int, end: Int }
        var file: FileState
        var never: [Rule]
        var askFirst: [Rule]
        var ignoreApps: [String]
        var quiet: [Quiet]
        var quietNow: Bool
        var unreadQuiet: Int
        var unreadWhen: Int
        /// The lists that are longer in rules.md than here: "never", "ask_first" or "ignore_apps". nil: an older robind, which
        /// doesn't say.
        var cutLists: [String]?

        func isCut(_ s: RulesFile.Section) -> Bool {
            cutLists?.contains(s.rawValue.replacingOccurrences(of: " ", with: "_")) ?? false
        }
    }
    struct Me: Decodable, Equatable, Sendable { var file: FileState, bytes: Int, limit: Int }
    struct Work: Decodable, Equatable, Sendable {
        struct Job: Decodable, Equatable, Sendable { var label: String, startedMs: Double, etaMs: Double? }
        var busy: Bool
        var jobs: [Job]
    }
    struct People: Decodable, Equatable, Sendable { var state: String, count: Int }
    struct Activity: Decodable, Equatable, Sendable { var state: String, appSwitches: Int, facts: Int, lessonConcepts: Int }
    struct HandsPlanner: Decodable, Equatable, Sendable {
        var saved: Val<Bool>
        var active: Bool
        var overridden: Bool
    }

    var replyTo: Int?
    var settingsFile: FileState
    var settings: Values
    var englishLocales: EnglishVoiceLocales?
    var handsPlanner: HandsPlanner?
    var restartNeeded: [String]
    var lessonsSilent: Bool
    var ai: AI
    var connectors: Connectors
    var rules: Rules
    var me: Me
    /// What a restart of robind would stop: "drawing", "task" and "job". nil: an older robind, which doesn't say.
    var busy: [String]?
    var work: Work
    var people: People
    var activity: Activity
    /// These three are missing from an older robind.
    var models: Models?
    var choices: [Choice]?
    var providers: [Provider]?

    static func decode(_ data: Data) throws -> SettingsState {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(SettingsState.self, from: data)
    }

    var picked: AIName { AIName(rawValue: settings.brain.value) ?? .codex }
    var answering: AIName? { AIName(rawValue: ai.answering) }
    func state(of a: AIName) -> AIState { a == .codex ? ai.codex.state : ai.claude.state }
    var signingIn: AIName? { AIName.allCases.first { state(of: $0) == .signingIn } }

    /// What a restart of robind ends, as sentences. nil: nothing.
    var stops: String? {
        let has = Set(busy ?? [])
        let parts = [(has.contains("drawing") ? 1 : 0, "drawing"), (work.busy || has.contains("task") ? 1 : 0, "task"),
                     (max(work.jobs.count, has.contains("job") ? 1 : 0), "job")].filter { $0.0 > 0 }.map { counted($0.0, $0.1) }
        let list = [parts.dropLast().joined(separator: ", "), parts.last ?? ""].filter { !$0.isEmpty }.joined(separator: " and ")
        let doing = list.isEmpty ? nil : "This stops what Robin is doing: \(list)."
        let signIn = signingIn.map { (doing == nil ? "This stops" : "It also stops") + " the sign-in to \($0.title)." }
        return doing == nil && signIn == nil ? nil : [doing, signIn].compactMap { $0 }.joined(separator: " ")
    }

    /// robind applies a pick to the next request (docs/BRAINS.md): a running task, answer or drawing keeps its model, so
    /// switching the AI stops nothing. An older robind, which says no `models`, restarts for it.
    var appliesAtOnce: Bool { models != nil }
    /// What a switch of the AI stops, as sentences. nil: nothing, so nothing is asked.
    var switchStops: String? { appliesAtOnce ? nil : stops }

    /// The name of a model as the picker has it, or the part behind the slash.
    func modelName(_ value: String?) -> String? {
        guard let value else { return nil }
        if let c = choices?.first(where: { $0.value == value }) { return c.name }
        return String(value.split(separator: "/", maxSplits: 1).last ?? Substring(value))
    }

    /// The text below the two AIs. `handsOnCodex`: ROBIN_HANDS_BRAIN is `codex`. A model picked for a role is the one that
    /// runs it, so the sentence names it instead of the first AI that role would have asked.
    func whoAnswers(handsOnCodex: Bool) -> String {
        guard let fallback = ai.fallback else { return "" }
        var parts: [String] = []
        if let a = models?.answers, a.value != nil, let name = modelName(a.active) {
            parts.append("Answers use \(name).")
            parts.append(fallback ? "If it can’t answer, Robin uses another AI." : "Robin asks no other AI.")
        } else {
            parts.append(fallback ? "If the one you pick can’t answer, Robin uses the other." : "Robin uses only \(picked.title).")
        }
        if let h = models?.hands, h.value != nil, let name = modelName(h.active) {
            parts.append("Tasks that click and type use \(name).")
        } else if fallback && !handsOnCodex {
            parts.append("Tasks that click and type go to Claude first.")
        }
        return parts.joined(separator: " ")
    }
}

// MARK: what macOS and the app say

struct Permissions: Equatable, Sendable {
    enum Mic: String, Decodable, Sendable { case notAsked = "not_asked", denied, allowed }
    var mic = Mic.notAsked
    var micName = ""
    var screen = false
    var accessibility = false
    var calendarDenied = false
    var mailDenied = false

    /// Asks macOS without ever showing a prompt. `mail`: checked elsewhere, because that answer can take a while.
    static func read(mail: Bool) -> Permissions {
        var p = Permissions()
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: p.mic = .allowed
        case .notDetermined: p.mic = .notAsked
        default: p.mic = .denied
        }
        if p.mic == .allowed { p.micName = AVCaptureDevice.default(for: .audio)?.localizedName ?? "" }
        p.screen = CGPreflightScreenCaptureAccess()
        p.accessibility = AXIsProcessTrusted()
        p.calendarDenied = [.denied, .restricted, .writeOnly].contains(EKEventStore.authorizationStatus(for: .event))
        p.mailDenied = mail
        return p
    }

    /// True when the user said no to "Robin wants to control Mail". Unknown while Mail is closed.
    static func mailDenied() -> Bool {
        let t = NSAppleEventDescriptor(bundleIdentifier: "com.apple.mail")
        guard let d = t.aeDesc else { return false }
        return AEDeterminePermissionToAutomateTarget(d, typeWildCard, typeWildCard, false) == OSStatus(errAEEventNotPermitted)
    }
}

struct VoiceOption: Equatable, Sendable {
    var id: String
    var name: String

    static func name(_ name: String, _ quality: AVSpeechSynthesisVoiceQuality) -> String {
        // Some names end with their quality already.
        if name.hasSuffix(")") { return name }
        switch quality {
        case .premium: return "\(name) (Premium)"
        case .enhanced: return "\(name) (Enhanced)"
        default: return name
        }
    }

    /// The voices of the language that is spoken: `en` unless a language is set. A voice in another language would not say
    /// the answers.
    static func installed(language: String = "en") -> [VoiceOption] {
        AVSpeechSynthesisVoice.speechVoices().filter { Tongues.base($0.language) == Tongues.base(language) }
            .sorted { ($0.quality.rawValue, $1.name) > ($1.quality.rawValue, $0.name) }
            .map { VoiceOption(id: $0.identifier, name: name($0.name, $0.quality)) }
    }

    /// The name inside the identifier of a voice that is gone: "com.apple.voice.premium.en-US.Ava".
    static func gone(_ id: String) -> String {
        let last = id.split(separator: ".").last.map(String.init) ?? id
        return name(last, id.contains(".premium.") ? .premium : id.contains(".enhanced.") ? .enhanced : .default)
    }
}

enum InstalledApps {
    /// The apps in the usual folders and those that run.
    static func all() -> [AppNames] {
        let dirs = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities", NSHomeDirectory() + "/Applications"]
        let running = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }
        return all(in: dirs, running: running.compactMap { a in a.localizedName.map { (a.bundleURL, $0) } })
    }

    /// Each app by the name it has while it runs: robind compares a line in rules.md with that one, and Finder can show another.
    static func all(in dirs: [String], running: [(app: URL?, name: String)]) -> [AppNames] {
        var found: [String: AppNames] = [:]
        for d in dirs {
            for f in (try? FileManager.default.contentsOfDirectory(atPath: d)) ?? [] where f.hasSuffix(".app") {
                let u = URL(fileURLWithPath: "\(d)/\(f)")
                found[u.resolvingSymlinksInPath().path] = AppNames(at: u)
            }
        }
        for a in running {
            let path = a.app?.resolvingSymlinksInPath().path ?? a.name
            var app = found[path] ?? a.app.map { AppNames(at: $0) } ?? AppNames(name: "")
            app.others.append(app.name)
            app.name = plainName(a.name)
            found[path] = app
        }
        // Two apps with one name are one line in the list.
        let one = Dictionary(found.values.map { ($0.name, $0) }) { a, b in AppNames(name: a.name, file: a.file, others: a.others + b.all, bundleID: a.bundleID.isEmpty ? b.bundleID : a.bundleID) }
        return one.values.filter { !["Robin", ""].contains($0.name) }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}

/// The files the window edits or shows.
struct RobinFiles: Sendable {
    var settings: URL
    var rules: URL
    var me: URL
    /// The user's notes for single apps (`AppNotes`).
    var apps: URL
    var draft: URL
    var mcp: URL
    var teach: URL
    /// robind's own: the folder with the names, and its database beside the draft.
    var history: URL
    var activity: URL
    /// Where `robin-hook` adds its hook.
    var claude: URL
    var codex: URL

    /// The same folder robind reads: `$HOME/Robin`, with ROBIN_SETTINGS for tests.
    static func standard(_ env: [String: String] = ProcessInfo.processInfo.environment, support: URL = supportDir()) -> RobinFiles {
        let home = URL(fileURLWithPath: env["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory(), isDirectory: true)
        var f = RobinFiles(settings: own(env), dir: home.appendingPathComponent("Robin", isDirectory: true), support: support, home: home)
        if let c = env["CODEX_HOME"] { f.codex = URL(fileURLWithPath: c, isDirectory: true).appendingPathComponent("config.toml") }
        return f
    }

    /// The files of a test run: ROBIN_SETTINGS and what is beside it, never the user's. nil without it.
    static func test(_ env: [String: String] = ProcessInfo.processInfo.environment) -> RobinFiles? {
        guard let f = own(env) else { return nil }
        let dir = f.deletingLastPathComponent()
        return RobinFiles(settings: f, dir: dir, support: dir, home: dir)
    }

    private static func own(_ env: [String: String]) -> URL? {
        env["ROBIN_SETTINGS"].flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : URL(fileURLWithPath: $0) }
    }

    private init(settings own: URL?, dir: URL, support: URL, home: URL) {
        settings = own ?? dir.appendingPathComponent("settings.json")
        rules = dir.appendingPathComponent("rules.md")
        me = dir.appendingPathComponent("me.md")
        apps = dir.appendingPathComponent("apps.md")
        draft = support.appendingPathComponent("me.draft")
        mcp = dir.appendingPathComponent("mcp.json")
        teach = dir.appendingPathComponent("teach.md")
        history = dir.appendingPathComponent("history", isDirectory: true)
        activity = support.appendingPathComponent("memory.db")
        claude = home.appendingPathComponent(".claude/settings.json")
        codex = home.appendingPathComponent(".codex/config.toml")
    }
}

/// "22:00". Midnight as the end of a range is 1440 minutes.
func clock(_ minutes: Int) -> String { String(format: "%02d:%02d", minutes / 60, minutes % 60) }

/// "1 name", "38 names".
func counted(_ n: Int, _ one: String, _ many: String? = nil) -> String { "\(n) \(n == 1 ? one : many ?? one + "s")" }

// MARK: headline

/// What a button of the Status tab does.
enum Act: Equatable {
    case allowMicrophone, openMicrophone, showRules, showSettings, restartRobin
    case signIn(AIName), cancelSignIn, get(AIName)
    /// "Try it" of the headline: the bar opens with a sample in its field.
    case tryBar

    /// robind does it, so it needs a connection.
    var needsRobind: Bool {
        switch self {
        case .signIn, .cancelSignIn: true
        default: false
        }
    }
}

struct ActButton: Equatable {
    var title: String
    var act: Act
}

struct Headline: Equatable {
    /// The row of the table in the spec, H1 to H14. 0: robind has not answered yet.
    var code: Int
    var title: String
    var line = ""
    var button: ActButton?

    /// Robin can't do its work until the user acts: the window opens on Status.
    var opensStatus: Bool { (2...7).contains(code) || code == 10 }

    struct Facts {
        var state: SettingsState?
        var mic = Permissions.Mic.allowed
        var restarting = false
        var stopped = false
        /// No connection for over 3 s.
        var offline = false
        var earsProblem: String?
        var paused = false
        var minuteOfDay = 0
        var screen = false
        var accessibility = false
        /// The sample "Try it" puts in the bar, in the language Robin hears. nil: none.
        var tryWords: String?
    }

    /// The words "Try it" puts in the bar: opening Calculator, in the language of the table that Robin hears, or in English when it
    /// hears English. nil when that table has no way to name an app: no English sample for someone who talks another language.
    static func sample(in tongue: Tongue?) -> String? {
        guard let tongue else { return "open Calculator" }
        return tongue.open.first(where: { $0.contains("{}") })?.replacingOccurrences(of: "{}", with: "Calculator")
    }

    /// The first thing that applies wins.
    static func of(_ f: Facts) -> Headline {
        if f.restarting { return Headline(code: 1, title: "Restarting…") }
        if f.stopped {
            return Headline(code: 2, title: "Robin has stopped", line: "Nothing you say is acted on.",
                            button: ActButton(title: "Restart Robin", act: .restartRobin))
        }
        var h = connected(f)
        // Robin can't hear for its own reason: that stays the thing to solve.
        if f.offline && f.state != nil && !(5...7).contains(h.code) {
            h.line = "Reconnecting…"
            if h.button?.act.needsRobind == true { h.button = nil }
        }
        return h
    }

    private static func connected(_ f: Facts) -> Headline {
        let s = f.state
        if let file = s?.rules.file, file.broken {
            let show = ActButton(title: "Show rules.md", act: .showRules)
            if file.inUse == "older" {
                return Headline(code: 4, title: "Robin can’t read rules.md", line: "The version from before still applies until Robin restarts.", button: show)
            }
            return Headline(code: 3, title: "Robin can’t read rules.md", line: "Until you fix it, Robin asks before every step, saves no names, skips notifications and looks at apps only when you ask, ignored ones too. Quiet hours don’t apply.", button: show)
        }
        switch f.mic {
        case .notAsked:
            return Headline(code: 5, title: "Robin can’t hear you yet", line: "It needs the microphone to hear its name.",
                            button: ActButton(title: "Allow microphone", act: .allowMicrophone))
        case .denied:
            return Headline(code: 6, title: "Robin can’t hear you", line: "Turn on Robin under Microphone in System Settings.",
                            button: ActButton(title: "Open System Settings", act: .openMicrophone))
        case .allowed: break
        }
        if let p = f.earsProblem { return Headline(code: 7, title: "Robin can’t hear you", line: p) }
        if f.paused { return Headline(code: 8, title: "Listening is paused", line: stillRuns(s)) }
        guard let s else { return Headline(code: 0, title: "Starting…") }
        // A lost connection ends the sign-in too.
        if let a = s.signingIn, !f.offline {
            return Headline(code: 9, title: "Finish signing in to \(a.title)", line: "Your browser is open.",
                            button: ActButton(title: "Cancel sign-in", act: .cancelSignIn))
        }
        let picked = s.picked, state = s.state(of: picked)
        guard let answering = s.answering else {
            // What happened to the last request says nothing about the next one.
            let past: String? = switch state {
            case .offline: "\(picked.title) had no internet connection. Ask again."
            case .failed: "\(picked.title)’s last request failed. Ask again."
            case .limit: "\(picked.title) was at its limit. Ask again later."
            default: nil
            }
            if let past { return Headline(code: 10, title: "Robin couldn’t answer last time", line: past) }
            return Headline(code: 10, title: "Robin has no AI to answer with", line: state.reason(picked).map { $0 + "." } ?? "",
                            button: state.button(picked))
        }
        if s.settingsFile.broken {
            return Headline(code: 11, title: "Robin can’t read settings.json",
                            line: s.settingsFile.inUse == "none" ? "Every setting is at its default, and no names are saved." : "Your last settings still apply.",
                            button: ActButton(title: "Show settings.json", act: .showSettings))
        }
        let on = "Robin is listening"
        // Ready: both permissions are given and an AI answers. Then the bar can be tried.
        let tryIt = f.screen && f.accessibility && f.tryWords != nil ? ActButton(title: "Try it", act: .tryBar) : nil
        if answering != picked {
            if s.restartNeeded.contains("brain") { return Headline(code: 12, title: on, line: picked.didNotRestart, button: tryIt) }
            return Headline(code: 12, title: on, line: (state.reason(picked).map { $0 + ", so " } ?? "") + "\(answering.title) answers.", button: tryIt)
        }
        if s.rules.quietNow, let q = s.rules.quiet.first(where: { $0.contains(f.minuteOfDay) }) {
            return Headline(code: 13, title: on, line: "Quiet hours until \(clock(q.end % 1440)). Robin still answers you.", button: tryIt)
        }
        return Headline(code: 14, title: on, line: "Say “Robin”, then what you want.", button: tryIt)
    }

    /// A pause stops the microphone only.
    private static func stillRuns(_ s: SettingsState?) -> String {
        switch (s?.settings.ambientHelp.value ?? false, s?.settings.notificationSummaries.value ?? false) {
        case (true, true): "Ambient help and notification summaries still run."
        case (true, false): "Ambient help still runs."
        case (false, true): "Notification summaries still run."
        case (false, false): ""
        }
    }
}

extension SettingsState.Rules.Quiet {
    func contains(_ m: Int) -> Bool { start <= end ? (start..<end).contains(m) : m >= start || m < end }
}

extension AIState {
    /// Why this AI does not answer, as the first part of a sentence. nil: it could.
    func reason(_ a: AIName) -> String? {
        switch self {
        case .notInstalled: "\(a.title) isn’t installed"
        case .signingIn: "\(a.title) is waiting for your browser"
        case .signedOut: "\(a.title) is signed out"
        case .apiKey: "\(a.title) is signed in with an API key, which Robin doesn’t use"
        case .outOfSync: "\(a.title)’s sign-in is out of sync"
        case .limit: "\(a.title) is at its limit"
        case .offline: "\(a.title) has no internet connection"
        case .failed: "\(a.title)’s last request failed"
        case .checking, .unknown, .ready: nil
        }
    }

    func text(answeringForOther: Bool) -> String {
        switch self {
        case .notInstalled: "Not installed"
        case .signingIn: "Waiting for your browser"
        case .checking: "Checking…"
        case .signedOut: "Signed out"
        case .apiKey: "Signed in with an API key, which Robin doesn’t use"
        case .outOfSync: "Sign-in out of sync"
        case .limit: "At its limit"
        case .offline: "No internet connection"
        case .failed: "The last request failed"
        case .unknown: "Robin can’t tell if it is signed in"
        case .ready: answeringForOther ? "Signed in, answering now" : "Signed in"
        }
    }

    func button(_ a: AIName) -> ActButton? {
        switch self {
        case .signedOut, .outOfSync, .unknown: ActButton(title: "Sign in to \(a.title)", act: .signIn(a))
        case .signingIn: ActButton(title: "Cancel sign-in", act: .cancelSignIn)
        case .notInstalled: ActButton(title: a == .codex ? "Get Codex" : "Get Claude Code", act: .get(a))
        case .apiKey: ActButton(title: a == .codex ? "Sign in with ChatGPT" : "Sign in to Claude", act: .signIn(a))
        case .limit, .offline, .failed, .checking, .ready: nil
        }
    }
}

// MARK: saving

enum SettingKey: String, CaseIterable, Sendable {
    case brain, voice
    case voiceLanguage = "voice_language", voiceAccuracy = "voice_accuracy"
    case speakAnswers = "speak_answers", ambientHelp = "ambient_help"
    case notificationSummaries = "notification_summaries", rememberPeople = "remember_people"
    case modelHands = "model_hands", modelAnswers = "model_answers", modelDrawing = "model_drawing"
    case modelFallback = "model_fallback", effort, claudePath = "claude_path", codexPath = "codex_path", providers
    case speechPauseMs = "speech_pause_ms", maxSteps = "max_steps", takeOver = "take_over", instantCommands = "instant_commands"
    case plannerPreview = "planner_preview"
    case screenshots, screenshotWidth = "screenshot_width", pointerSpeed = "pointer_speed", keepDrawings = "keep_drawings"
    case shortcut, talkKey = "talk_key"
    case dotChannel = "dot_channel", dotAddress = "dot_address", dotFrom = "dot_from", dotConfirmed = "dot_confirmed"

    var row: RowID {
        switch self {
        case .brain: .brain
        case .voice: .voice
        case .voiceLanguage: .voiceLanguage
        case .voiceAccuracy: .voiceAccuracy
        case .speakAnswers: .speak
        case .ambientHelp: .ambient
        case .notificationSummaries: .summaries
        case .rememberPeople: .people
        case .modelHands: .modelHands
        case .modelAnswers: .modelAnswers
        case .modelDrawing: .modelDrawing
        case .modelFallback: .modelFallback
        case .effort: .effort
        case .claudePath: .claudePath
        case .codexPath: .codexPath
        case .providers: .providers
        case .speechPauseMs: .speechPause
        case .maxSteps: .maxSteps
        case .takeOver: .takeOver
        case .instantCommands: .instantCommands
        case .plannerPreview: .plannerPreview
        case .screenshots: .screenshots
        case .screenshotWidth: .screenshotWidth
        case .pointerSpeed: .pointerSpeed
        case .keepDrawings: .keepDrawings
        case .shortcut: .shortcut
        case .talkKey: .talkKey
        case .dotChannel, .dotAddress, .dotFrom, .dotConfirmed: .dot
        }
    }
}

/// The rows that can say how a save went.
enum RowID: String, CaseIterable, Sendable {
    case brain, speak, voice, voiceLanguage, voiceAccuracy, ambient, summaries, people, quiet, apps, rules, me, login, claudeCode, codexAlerts, activity
    case modelHands, modelAnswers, modelDrawing, modelFallback, effort, claudePath, codexPath, providers
    case speechPause, maxSteps, takeOver, instantCommands, screenshots, screenshotWidth, pointerSpeed, keepDrawings, shortcut, talkKey, dot
    case appNotes
    case plannerPreview
}

enum Note: Equatable, Sendable {
    /// Sent. `slow` after 300 ms, when it gets a text.
    case saving(slow: Bool)
    case saved
    /// Not saved, and why. `show`: trying again can't help while the file is as it is, so the button shows it.
    case failed(String, show: Bool = false)
    /// Written, but robind has not said that it uses it.
    case unconfirmed
}

enum RulesEdit: Equatable, Sendable {
    case add(String, RulesFile.Section)
    /// `cut`: the text is only the start of the line. nil: robind doesn't say.
    case remove(String, RulesFile.Section, cut: Bool? = nil)
    /// The one range, nil for none.
    case quiet(String?)
}

/// The rule being put together. Nothing is saved before "Add rule".
struct RuleDraft: Equatable {
    static let actions: [(line: String, title: String)] = [
        ("send", "send messages or mail"), ("send money", "pay or send money"), ("delete", "delete"), ("type", "type text"),
        ("open", "open an app or page"),
    ]
    var never = true
    /// Empty: other words, in `other`.
    var action = "send"
    var other = ""
    /// Empty: in any app.
    var app = ""
    /// The words of `other` that count. nil: not checked yet.
    var words: [String]?

    /// What goes into rules.md.
    var line: String {
        let what = action.isEmpty ? other.trimmingCharacters(in: .whitespacesAndNewlines) : action
        return app.isEmpty ? what : "\(what) in `\(app)`"
    }
    var usable: Bool { !action.isEmpty || words?.isEmpty == false }
}

/// A question, or the list of names, on top of the window.
enum Sheet: Equatable, Identifiable {
    /// `stops`: what ends with it (`SettingsState.stops`).
    case switchAI(AIName, stops: String), restart(Restart, stops: String), replaceKey(AIName)
    case names, forget(String), clearNames(Int), eraseActivity(switches: Int, facts: Int, concepts: Int)
    /// The notes of one app in apps.md: its ID, the name the window shows and how many notes go.
    case removeApp(id: String, name: String, notes: Int)
    /// The sheet of one provider (`ProviderSetup`).
    case provider(String)
    /// One sheet whose content changes, so "Forget Jonas?" does not close the list first.
    var id: Int { 0 }
}

/// What a button of the window starts again: robind, or the whole app, which has robind with it.
enum Restart: Equatable { case robind, app }

struct Question: Equatable {
    var title: String
    var text: String
    var button: String
}

extension Sheet {
    /// nil for the list of names.
    var question: Question? {
        switch self {
        case .names, .provider: return nil
        case .switchAI(let a, let stops): return Question(title: "Switch to \(a.title) now?", text: stops, button: "Switch now")
        case .restart(_, let stops): return Question(title: "Restart Robin now?", text: stops, button: "Restart now")
        case .replaceKey(let a):
            let title = a == .codex ? "Sign in with ChatGPT" : "Sign in to Claude"
            return Question(title: "\(title)?", text: "This replaces the API key that \(a.title) uses now.", button: title)
        case .forget(let name):
            return Question(title: "Forget \(name)?", text: "Robin won’t learn this name again.", button: "Forget \(name)")
        case .clearNames(let n):
            return Question(title: "Clear \(counted(n, "name"))?",
                            text: "Robin learns a name again the next time you talk with that person. You can’t undo this.",
                            button: "Clear \(counted(n, "name"))")
        case .removeApp(_, let name, let n):
            return Question(title: "Remove the notes for \(name)?",
                            text: "Robin goes back to its own note for this app, if it has one." + (n > 0 ? " Your \(counted(n, "note")) \(n == 1 ? "is" : "are") deleted from apps.md." : ""),
                            button: "Remove \(name)")
        case .eraseActivity(let s, let f, let c):
            return Question(title: "Erase all activity?",
                            text: "This removes \(counted(s, "app switch", "app switches")), \(counted(f, "fact")) and your progress in \(counted(c, "lesson concept")). You can’t undo this.",
                            button: "Erase activity")
        }
    }
}

struct AgentState: Equatable, Sendable {
    var claude: String
    var codex: String
    var canInstall: Bool
}

enum LoginState: String, Decodable, Sendable { case on, off, needsApproval = "needs_approval" }

// MARK: the model

/// The level of the microphone, apart from the model: it changes 15 times a second and only the meter needs it.
@MainActor
final class MicLevel: ObservableObject {
    @Published var value: Float = 0
}

/// Everything the settings window and the menu show, and every change they make. It writes no log line with a value, a
/// name or a text. All it does outside itself goes through the closures below. Without them (fixtures and tests) nothing
/// is sent, opened or started, and without `files` nothing is written.
@MainActor
final class SettingsModel: ObservableObject {
    @Published private(set) var state: SettingsState?
    @Published private(set) var permissions = Permissions()
    @Published private(set) var paused = false
    /// Why Robin can't hear, while it can't (`Ears.onProblem`).
    @Published private(set) var earsProblem: String?
    @Published private(set) var restarting = false
    @Published private(set) var stopped = false
    @Published private(set) var offline = false
    @Published private(set) var minuteOfDay = 0
    @Published private(set) var nowMinute = 0
    @Published private(set) var notes: [RowID: Note] = [:]
    @Published private(set) var switching: AIName?
    /// Why the last sign-in did not work, when robind's state can't show it.
    @Published private(set) var signInProblem: [AIName: String] = [:]
    /// "Allow Screen Recording" was pressed: macOS applies it only to a new process.
    @Published private(set) var screenAsked = false
    @Published private(set) var agents: AgentState?
    @Published private(set) var agentsChanged: Set<RowID> = []
    @Published private(set) var login = LoginState.off
    @Published private(set) var voices: [VoiceOption] = []
    @Published private(set) var bestVoice = ""
    /// The apps on this Mac and those that run. nil: not looked up yet.
    @Published private(set) var installedApps: [AppNames]?
    @Published private(set) var names: (list: [String], more: Int)?
    @Published private(set) var namesProblem: String?
    @Published var sheet: Sheet?
    /// Counts the connections to robind: an answer that belongs to an earlier one is not used.
    @Published private(set) var link = 0
    @Published var tab = Tab.status
    @Published private(set) var draft = RuleDraft()
    @Published private(set) var meText = ""
    @Published private(set) var meProblem: MeProblem?
    @Published private(set) var meLoaded = false
    /// apps.md as it was read last. nil: not read yet.
    @Published private(set) var apps: AppNotes.Read?
    /// The notes being written for one app. Nothing of it is on the disk before "Save".
    @Published private(set) var appDraft: AppDraft?
    /// The headline's button takes the keyboard when the window opens (first run).
    @Published private(set) var focusHeadline = false
    let level = MicLevel()
    /// The last sentence that began with "Robin". In memory only.
    private(set) var lastHeard: String? { willSet { if visible { objectWillChange.send() } } }

    enum Tab: String, CaseIterable, Sendable {
        case status, general, tasks, privacy
        var title: String { rawValue.capitalized }
    }
    enum MeProblem: Equatable, Sendable { case changed, unreadable }

    var send: ([String: Any]) -> Void = { _ in }
    var open: (URL) -> Void = { _ in }
    var reveal: (URL) -> Void = { _ in }
    var legacySpeechPermission: LegacySpeechPermission?
    var requestMicrophone: () -> Void = {}
    var requestScreen: () -> Void = {}
    var requestAccessibility: () -> Void = {}
    /// Starts the whole app again, with this window open.
    var relaunch: () -> Void = {}
    /// Starts robind again. The answer says whether this app is connected to the new one. It comes after that connection's
    /// `connected()`.
    var restartHelper: (@escaping (Bool) -> Void) -> Void = { $0(false) }
    var pauseChanged: (Bool) -> Void = { _ in }
    var playSample: () -> Void = {}
    var readPermissions: ((_ mailDenied: Bool) -> Permissions)?
    var readAgents: () async -> AgentState? = { nil }
    var setAgent: (_ agent: String, _ on: Bool) async -> Bool = { _, _ in false }
    var readLogin: () -> LoginState = { .off }
    var setLogin: (Bool) -> Void = { _ in }
    var openLoginSettings: () -> Void = {}
    var openWindow: (Tab) -> Void = { _ in }
    /// "Try it" of the dot: the fixed hello goes into the ChatGPT app's message box, as a link, and the answer says why not
    /// or nil when macOS opened it. Fixtures and tests open nothing.
    var tryDot: @MainActor (_ ref: String, _ text: String) async -> DotLink.Problem? = { _, _ in .refused }
    /// The addresses of the accounts in Mail (`mail.accounts`). Asked only after the user's click, and never starts Mail.
    var mailAccounts: @MainActor (@escaping SkillDone) -> Void = { $0(false, "not_running", nil) }
    var readVoices: (@Sendable () -> [VoiceOption])?
    /// The voice Robin takes when none is picked.
    var readBestVoice: () -> String = { "" }
    var readApps: (@Sendable () -> [AppNames])?
    /// Spoken by VoiceOver.
    var announce: (String) -> Void = { _ in }
    /// A new `settings_state` is in use, or the user pressed a switch: the mark, the notification reader and the voice follow.
    var valuesChanged: () -> Void = {}
    var headlineChanged: (Headline) -> Void = { _ in }
    /// Closed or covered, the microphone's level is not measured.
    var visibleChanged: (Bool) -> Void = { _ in }

    /// Times in seconds. Tests make them short.
    struct Times {
        var slow = 0.3, saved = 2.0, answer = 5.0, restart = 15.0, lost = 3.0, wordCheck = 0.15, meQuiet = 1.0, signIn = 330.0, provider = 60.0
    }
    var times = Times()

    private let files: RobinFiles?
    /// Reads and writes of the user's files, one after the other. Quit waits for it, so nothing slow may be on it.
    private let disk = DispatchQueue(label: "robin.settings.files", qos: .userInitiated)
    /// What macOS may take long to answer.
    private let lookups = DispatchQueue(label: "robin.settings.lookups", qos: .userInitiated)
    private(set) var visible = false
    private var watch: Timer?
    private var mailDenied = false
    private var nextID = 0
    private var replies: [Int: CheckedContinuation<Reply?, Never>] = [:]
    /// The robind of the current connection has sent its state.
    private var fresh = false
    private var voiceFileWatch: Task<Void, Never>?
    private var lostCheck: Task<Void, Never>?

    /// What the controls show until robind confirms it.
    private var pending: [SettingKey: SettingValue] = [:] { willSet { objectWillChange.send() } }
    private var waiting: [SettingKey: SettingValue] = [:]
    private var savingSettings = false
    /// Changed by voice: robind has it in memory already.
    private var spoken: Set<SettingKey> = []

    private struct Edit { var id: Int, row: RowID, what: RulesEdit }
    private var edits: [Edit] = [] { willSet { objectWillChange.send() } }
    private var waitingEdits: [Edit] = []
    /// What could not be written, for "Try again" and for the next edit of the row.
    private var notWritten: [RowID: [RulesEdit]] = [:]
    private var savingRules = false
    private var nextEdit = 0
    /// The quiet hours written last, until robind's list has them.
    private var writtenQuiet: String??

    private var noteTurn: [RowID: Int] = [:]
    private var retries: [RowID: () -> Void] = [:]

    private var savingApps = false
    private var meBase = ""
    private var meCRLF = false
    private var meDirty = false
    private var savingMe = false
    private var meTimer: Task<Void, Never>?
    private var wordCheck: Task<Void, Never>?
    private var watching: AnyCancellable?
    private var headlineDue = false
    private var lastHeadline: Headline?

    /// The voice language: its row, its download and the messages to robind (VoiceLanguage.swift).
    let language: VoiceLanguageController
    private var followingLanguage: AnyCancellable?

    init(files: RobinFiles?, language: VoiceLanguageController? = nil) {
        self.files = files
        self.language = language ?? VoiceLanguageController(tongues: Tongues.shared(), models: SpeechBackendModels.current,
                                                            systemLanguage: Locale.current.language.languageCode?.identifier)
        watching = objectWillChange.sink { [weak self] in self?.headlineMayChange() }
        followingLanguage = self.language.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
        self.language.write = { [weak self] v in self?.set(.voiceLanguage, v.map { .text($0) } ?? .null) }
        clockTick()
    }

    /// robind has the key `voice_language`, so it has the word tables. An older robind does not: it only knows English.
    @discardableResult
    func followVoiceLanguage() -> Bool {
        language.setting(text(.voiceLanguage), daemonKnows: state?.reports(.voiceLanguage) == true,
                         englishLocales: state?.englishLocales?.values ?? [])
        return fresh
    }

    var voiceLanguageEditable: Bool { live && fresh }

    @Published var voiceRefinementStatus: SpeechRefinementStatus = .waiting

    /// Only an acknowledged setting enables the second pass. A local off
    /// selection cancels capture at once, while its save is still in progress.
    var voiceAccuracy: VoiceAccuracy? {
        guard fresh, let state, state.reports(.voiceAccuracy),
              case .text(let value) = state.value(.voiceAccuracy),
              let confirmed = VoiceAccuracy(rawValue: value) else { return nil }
        return pending[.voiceAccuracy] == .text("apple") ? .apple : confirmed
    }

    var voiceAccuracyCaption: String {
        guard fresh else { return "Waiting for Robin’s helper. Standard dictation still works." }
        guard state?.reports(.voiceAccuracy) == true else {
            return "Requires a newer Robin helper. Standard dictation still works."
        }
        guard voiceAccuracy != nil else { return "Robin couldn’t read this choice. Standard dictation still works." }
        switch voiceRefinementStatus {
        case .unsupported: return "Requires Apple silicon, macOS 26 or later, and current dictation."
        case .nonEnglish: return "Available only for an installed English voice language. Standard dictation still works."
        case .waiting: return "Available when Robin is listening in the selected English voice language."
        case .checking: return "Checking for Apple’s on-device recognizer."
        case .missing(let locale):
            return "Apple’s recognizer for \(VoiceLanguageController.localeName(locale)) isn’t installed. Reopen Settings to check again."
        case .failed:
            return "Apple’s recognizer couldn’t refine the text. Reopen Settings to try again. Standard dictation still works."
        case .ready:
            return "Refines text Robin types using Apple’s installed on-device recognizer. If refinement fails, Robin uses standard dictation."
        }
    }

    func canSelectVoiceAccuracy(_ on: Bool) -> Bool {
        guard files != nil, live, voiceAccuracy != nil else { return false }
        return on ? voiceRefinementStatus.canEnable : text(.voiceAccuracy) == "best"
    }

    func selectVoiceAccuracy(_ on: Bool) {
        set(.voiceAccuracy, .text(on ? "best" : "apple"))
    }

    // MARK: headline

    var headline: Headline {
        Headline.of(Headline.Facts(state: state, mic: permissions.mic, restarting: restarting || switching != nil, stopped: stopped, offline: offline,
                                   earsProblem: earsProblem, paused: paused, minuteOfDay: minuteOfDay,
                                   screen: permissions.screen, accessibility: permissions.accessibility, tryWords: tryWords))
    }

    /// What "Try it" puts in the bar: the phrase the Status tab shows, in the language Robin hears. A language whose table has no
    /// way to open an app gets no sample, and no English one.
    var tryWords: String? { Headline.sample(in: language.sayingTongue) }

    /// The shortcut as the bar has it on, or as the file says before the app has registered it. Empty: none.
    @Published private(set) var shortcutApplied: String?
    func shortcutIs(_ text: String) { if text != shortcutApplied { shortcutApplied = text } }

    /// "Or press ⌃⌥Space and type.", or nil when there is no shortcut to teach.
    var shortcutLine: String? {
        (shortcutApplied ?? text(.shortcut)).flatMap(Shortcut.init).map { "Or press \($0.symbols) and type." }
    }

    /// Puts the sample in the bar. The bar writes over nothing of the user's (`BarController.prefill`).
    var tryBar: (String) -> Void = { _ in }

    /// Robin acts on what it hears.
    var canHear: Bool { permissions.mic == .allowed && !paused && earsProblem == nil && !stopped && !restarting }
    /// robind is there to do what a control asks.
    var live: Bool { state != nil && !offline && !stopped && !restarting && switching == nil }

    /// Looked at once after all changes of one event.
    private func headlineMayChange() {
        guard !headlineDue else { return }
        headlineDue = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.headlineDue = false
            let h = self.headline
            guard h != self.lastHeadline else { return }
            let first = self.lastHeadline == nil
            self.lastHeadline = h
            self.headlineChanged(h)
            if !first { self.tell([h.title, h.line].filter { !$0.isEmpty }.joined(separator: ". ")) }
        }
    }

    /// VoiceOver says it, while the window is there to be read.
    private func tell(_ s: String) { if visible { announce(s) } }

    // MARK: window

    /// The window came on screen, or is closed or fully covered. Covered, nothing is read, asked or drawn.
    func setVisible(_ on: Bool) {
        guard on != visible else { return }
        visible = on
        visibleChanged(on)
        sendWatch()
        watch?.invalidate()
        watch = nil
        guard on else {
            focusHeadline = false
            agentsChanged = []
            level.value = 0
            return
        }
        refresh()
        refreshSlow()
        openMe()
        loadApps()
        let t = Timer(timeInterval: 1, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.refresh() } }
        RunLoop.main.add(t, forMode: .common)
        watch = t
    }

    /// The window closes: the text goes to the disk now, not one second after the last key.
    func windowClosed() {
        sheet = nil
        if meDirty { Task { await saveMe() } }
        setVisible(false)
    }

    private func sendWatch() {
        nextID += 1
        send(["type": "settings_watch", "id": nextID, "on": visible])
    }

    /// Permissions and the clock. Cheap: it runs every second while the window is visible.
    func refresh() {
        clockTick()
        guard let read = readPermissions else { return }
        let p = read(mailDenied)
        if p != permissions { permissions = p }
    }

    /// The menu shows the headline and two switches. robind's answer comes while it is open.
    func refreshForMenu() {
        refresh()
        let l = readLogin()
        if l != login { login = l }
        if !visible { Task { _ = await request("settings_reload") } }
    }

    /// The list of voices again: the language that is spoken changed.
    func refreshVoices() {
        guard let v = readVoices else { return }
        Task {
            let all = await run(on: lookups, v)
            if all != voices { voices = all }
        }
    }

    /// What takes longer to ask: when the window opens and when the user comes back from System Settings.
    func refreshSlow() {
        loadApps()
        let l = readLogin()
        if l != login { login = l }
        Task {
            if readPermissions != nil {
                let denied = await run(on: lookups) { Permissions.mailDenied() }
                if denied != mailDenied { mailDenied = denied; refresh() }
            }
            if let v = readVoices {
                let all = await run(on: lookups, v), best = readBestVoice()
                if all != voices { voices = all }
                if best != bestVoice { bestVoice = best }
            }
            if let a = readApps {
                let list = await run(on: lookups, a)
                if list != installedApps { installedApps = list }
            }
            let g = await readAgents()
            if g != agents { agents = g }
        }
    }

    private func clockTick() {
        let now = Date(), c = Calendar.current.dateComponents([.hour, .minute], from: now)
        let m = (c.hour ?? 0) * 60 + (c.minute ?? 0)
        if m != minuteOfDay { minuteOfDay = m }
        let n = Int(now.timeIntervalSince1970 / 60)
        if n != nowMinute { nowMinute = n }
    }

    func focusHeadlineButton() { focusHeadline = true }

    /// Off the main thread.
    private func run<T: Sendable>(on queue: DispatchQueue, _ work: @escaping @Sendable () -> T) async -> T {
        await withCheckedContinuation { c in queue.async { c.resume(returning: work()) } }
    }
    private func onDisk<T: Sendable>(_ work: @escaping @Sendable () -> T) async -> T { await run(on: disk, work) }

    // MARK: from the app

    func setPaused(_ on: Bool) {
        guard on != paused else { return }
        paused = on
        if on { level.value = 0 }
        pauseChanged(on)
    }

    func ears(_ problem: String?) { if problem != earsProblem { earsProblem = problem } }
    func heard(_ sentence: String) { if sentence != lastHeard { lastHeard = sentence } }
    func hearing(_ v: Float) { if visible { level.value = v } }

    func connected() {
        fresh = false
        stopVoiceFileWatch()
        link += 1
        lostCheck?.cancel()
        if offline { offline = false }
        if stopped { stopped = false }
        // What was said and not saved ended with the robind that heard it.
        for k in unsavedSpeech { forget(k.row) }
        if visible { sendWatch() }
    }

    func disconnected() {
        fresh = false
        stopVoiceFileWatch()
        language.disconnected()
        link += 1
        let open = replies
        replies = [:]
        for c in open.values { c.resume(returning: nil) }
        lostCheck?.cancel()
        lostCheck = Task { [weak self, times] in
            try? await Task.sleep(for: .seconds(times.lost))
            if !Task.isCancelled { self?.offline = true }
        }
    }

    /// robind keeps quitting.
    func helperStopped() { if !stopped { stopped = true } }

    // MARK: requests

    enum Reply: Sendable {
        case state(SettingsState), words([String]), names([String], Int), done(Bool, String?), provider(ProviderDone)
    }

    /// nil: no answer in time, or the connection ended.
    private func request(_ type: String, _ fields: [String: Any] = [:], within s: Double? = nil) async -> Reply? {
        nextID += 1
        let id = nextID, limit = s ?? times.answer
        var m = fields
        m["type"] = type
        m["id"] = id
        return await withCheckedContinuation { c in
            replies[id] = c
            send(m)
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(limit))
                self?.answer(id, nil)
            }
        }
    }

    private func answer(_ id: Int?, _ r: Reply?) {
        if let id { replies.removeValue(forKey: id)?.resume(returning: r) }
    }

    /// A message of robind's for this window (docs/PROTOCOL.md). False: not one of them.
    @discardableResult
    func receive(_ m: [String: Any]) -> Bool {
        let id = m["id"] as? Int
        switch m["type"] as? String {
        case "settings_state":
            do { take(try SettingsState.decode(try JSONSerialization.data(withJSONObject: m))) }
            catch { log("settings_state not readable") }
        case "settings_set":
            guard let k = (m["key"] as? String).flatMap(SettingKey.init) else { return true }
            if let v = m["value"].flatMap(SettingValue.init(json:)) { set(k, v, bySpeech: true) }
        case "rule_checked": answer(id, .words(m["words"] as? [String] ?? []))
        case "people_names": answer(id, .names(m["names"] as? [String] ?? [], m["more"] as? Int ?? 0))
        case "settings_done": answer(id, .done(m["ok"] as? Bool ?? false, m["code"] as? String))
        case "provider_done": answer(id, .provider(ProviderDone(m)))
        default: return false
        }
        return true
    }

    // MARK: providers

    /// The sheet of one provider: its form, its Keychain item and its answers.
    private(set) lazy var providerSetup = ProviderSetup(model: self)

    enum ProviderWrite: Equatable, Sendable {
        /// In the file. `confirmed`: robind says that it has read this version.
        case saved(confirmed: Bool)
        case cannotRead, cannotWrite
        /// `providers` is something other than an object: it is left alone.
        case notProviders
    }

    /// Changes the fields of one provider in settings.json and keeps every other provider and key. One write at a time
    /// on the same queue as every other write of the file.
    func writeProvider(_ id: String, set fields: [String: String], remove names: [String]) async -> ProviderWrite {
        guard let url = files?.settings else { return .cannotWrite }
        let (rev, failed) = await onDisk { () -> (String?, ProviderWrite?) in
            do { return (try SettingsFile.setProvider(id, set: fields, remove: names, at: url), nil) }
            catch SettingsFile.Problem.notProviders { return (nil, .notProviders) }
            catch { return (nil, (try? SettingsFile.read(url)) != nil ? .cannotWrite : .cannotRead) }
        }
        if let failed { return failed }
        return .saved(confirmed: await confirmed(rev, \.settingsFile))
    }


    /// Several keys of settings.json in one write: all of them or none, and every other key stays, the unknown ones too.
    /// `remove` takes keys out. On the same queue as every other write of the file.
    func writeKeys(set values: [SettingKey: SettingValue], remove names: [SettingKey] = []) async -> KeysWrite {
        guard let url = files?.settings else { return .cannotWrite }
        nonisolated(unsafe) let json = Dictionary(uniqueKeysWithValues: values.map { ($0.key.rawValue, $0.value.json) })
        let gone = names.map(\.rawValue)
        let (rev, failed) = await onDisk { () -> (String?, KeysWrite?) in
            do { return (try SettingsFile.setKeys(json, remove: gone, at: url), nil) }
            catch { return (nil, (try? SettingsFile.read(url)) != nil ? .cannotWrite : .cannotRead) }
        }
        if let failed { return failed }
        return .saved(confirmed: await confirmed(rev, \.settingsFile))
    }

    /// What settings.json holds for this key now. nil: nothing, or the file can't be read.
    func fileValue(_ k: SettingKey) async -> SettingValue? {
        guard let url = files?.settings else { return nil }
        return await onDisk { (try? SettingsFile.read(url).json[k.rawValue]).flatMap(SettingValue.init(json:)) }
    }

    enum KeysWrite: Equatable, Sendable {
        /// In the file. `confirmed`: robind says that it has read this version.
        case saved(confirmed: Bool)
        case cannotRead, cannotWrite
    }

    /// What the Status tab sets up besides providers: program paths and the dot.
    private(set) lazy var statusSetup = StatusSetup(model: self)

    /// Asks this model one small question. nil: robind did not answer.
    func testProvider(_ provider: String, model: String) async -> ProviderDone? {
        await providerAnswer("provider_test", ["provider": provider, "model": model])
    }
    /// The models the provider has. nil: robind did not answer.
    func providerModels(_ provider: String) async -> ProviderDone? { await providerAnswer("provider_models", ["provider": provider]) }
    /// The Keychain item of this provider was written or removed: robind reads it again.
    func providerKeyChanged(_ provider: String) { send(["type": "provider_key_changed", "provider": provider]) }

    private func providerAnswer(_ type: String, _ fields: [String: Any]) async -> ProviderDone? {
        guard case .provider(let d)? = await request(type, fields, within: times.provider) else { return nil }
        return d
    }

    private func take(_ new: SettingsState) {
        var s = new
        s.replyTo = nil
        let first = !fresh
        fresh = true
        if stopped { stopped = false }
        // No sign-in runs any more, or this AI has an account now.
        for (a, why) in signInProblem where s.state(of: a) == .ready || (why == SettingsModel.signInBusy && s.signingIn == nil) {
            signInProblem[a] = nil
        }
        if s != state || (first && s.handsPlanner != nil) { state = s }
        if s.rules.file.ok { writtenQuiet = nil }
        settle(s)
        // me.md was changed outside while nothing here waits to be saved. One that robind can't read keeps its old `rev`.
        if visible, meLoaded, meProblem == .unreadable ? s.me.file.ok : s.me.file.broken || s.me.file.rev != meBase { openMe() }
        valuesChanged()
        followExternalVoiceEdits(s.englishLocales?.values ?? [])
        answer(new.replyTo, .state(new))
        // robind did not answer the check of a rule being written: again, now that it is there.
        if first || wordCheck == nil { checkWords() }
    }

    private func followExternalVoiceEdits(_ locales: Set<EnglishVoiceLocale>) {
        guard files != nil, !locales.isEmpty else { return stopVoiceFileWatch() }
        guard voiceFileWatch == nil else { return }
        // The regular settings subscription is only open while the window is visible.
        voiceFileWatch = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
                guard let self else { return }
                await self.reloadExternalVoiceChoice()
            }
        }
    }

    private func stopVoiceFileWatch() {
        voiceFileWatch?.cancel()
        voiceFileWatch = nil
    }

    func reloadExternalVoiceChoice() async {
        guard !visible, fresh, !savingSettings, let url = files?.settings,
              let state, let locales = state.englishLocales?.values, !locales.isEmpty else { return }
        let revision = state.settingsFile.rev, connection = link
        let previous = state.value(.voiceLanguage)
        let updated = await onDisk {
            guard let read = try? SettingsFile.read(url) else { return nil as (String, SettingValue)? }
            let value = read.json["voice_language"].flatMap(SettingValue.init(json:)) ?? .null
            return (read.rev, value)
        }
        guard !Task.isCancelled, link == connection, !savingSettings, self.state == state,
              let (diskRevision, next) = updated, diskRevision != revision, next != previous else { return }
        func supported(_ value: SettingValue) -> Bool {
            guard case .text(let text) = value, let english = EnglishVoiceLocale(locale: text) else { return false }
            return locales.contains(english)
        }
        if supported(next) || supported(previous) { _ = await request("settings_reload") }
    }

    /// robind has spoken again after a save that it did not confirm in time: what it says now is what applies, also when
    /// that is not what was picked here.
    private func settle(_ s: SettingsState) {
        for (row, n) in notes where n == .unconfirmed { forget(row) }
        // Said and not saved, but somebody wrote it to the file since. Otherwise robind's list still has the old value.
        for k in unsavedSpeech where pending[k] == s.value(k) { forget(k.row) }
    }

    /// Changed by voice, and the file could not be written.
    private var unsavedSpeech: [SettingKey] {
        spoken.filter { if case .failed = notes[$0.row] { true } else { false } }
    }

    /// The row shows what robind says, without a note.
    private func forget(_ row: RowID) {
        pending = pending.filter { $0.key.row != row }
        spoken = spoken.filter { $0.row != row }
        edits.removeAll { $0.row == row }
        end(row, nil)
    }

    // MARK: notes beside a row

    private func begin(_ row: RowID) {
        let turn = (noteTurn[row] ?? 0) + 1
        noteTurn[row] = turn
        notes[row] = .saving(slow: false)
        retries[row] = nil
        later(row, turn, times.slow) { $0.notes[row] = .saving(slow: true) }
    }

    private func onRetry(_ row: RowID, _ act: @escaping (SettingsModel) -> Void) {
        retries[row] = { [weak self] in if let self { act(self) } }
    }

    private func end(_ row: RowID, _ n: Note?) {
        let turn = (noteTurn[row] ?? 0) + 1
        noteTurn[row] = turn
        notes[row] = n
        switch n {
        case .saved:
            tell("Saved")
            later(row, turn, times.saved) { $0.notes[row] = nil }
        case .failed(let why, _): tell(why)
        case .unconfirmed: tell(SettingsModel.unconfirmedText)
        case .saving, nil: break
        }
    }

    private func later(_ row: RowID, _ turn: Int, _ s: Double, _ act: @escaping @MainActor (SettingsModel) -> Void) {
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(s))
            if let self, self.noteTurn[row] == turn { act(self) }
        }
    }

    static let unconfirmedText = "Written, but Robin hasn’t confirmed it."

    /// "Try again" beside a change that was not saved.
    func tryAgain(_ row: RowID) { retries[row]?() }

    /// "Check again": robind reads the files now and says which version it uses.
    func checkAgain(_ row: RowID) {
        guard let files else { return }
        begin(row)
        Task {
            let url = row.file(files)
            let rev = await onDisk { (try? Data(contentsOf: url)).map(SettingsFile.rev) }
            let ok = await confirmed(rev, row.usesFile)
            guard ok else { return end(row, .unconfirmed) }
            if row == .brain { return finishSwitch(confirmed: true) }
            let held = holds(row)
            pending = pending.filter { $0.key.row != row }
            edits.removeAll { $0.row == row }
            // Another change came after ours: the control shows what is there now, and that was not saved here.
            end(row, held ? .saved : nil)
        }
    }

    /// The rule for "Saved": the answer to our own request names the version we wrote.
    private func confirmed(_ rev: String?, _ file: KeyPath<SettingsState, FileState>) async -> Bool {
        guard let rev, case .state(let s)? = await request("settings_reload") else { return false }
        return s[keyPath: file].confirms(rev)
    }

    /// robind's state has what this row still waits for.
    private func holds(_ row: RowID) -> Bool {
        guard let state else { return false }
        return pending.allSatisfy { $0.key.row != row || state.value($0.key) == $0.value } && edits.allSatisfy { $0.row != row || state.has($0.what) }
    }

    // MARK: settings.json

    var plannerPreviewEditable: Bool {
        guard let planner = state?.handsPlanner, !planner.overridden, fresh, live, files != nil else { return false }
        if case .saving = notes[.plannerPreview] { return false }
        return true
    }

    var plannerPreviewStatus: String? {
        guard let state, let planner = state.handsPlanner else { return nil }
        let active = planner.active ? "on" : "off"
        let saved = planner.saved.value ? "on" : "off"
        if !fresh { return "The preview was \(active) when Robin last reported its status." }
        if planner.overridden { return "An environment override keeps the preview \(active). Your saved choice is \(saved)." }
        if state.settingsFile.broken { return "The preview is \(active). Robin can't read settings.json." }
        if planner.saved.problem != nil { return "The preview is \(active). Robin can't use the saved value." }
        if planner.saved.value != planner.active {
            return "The preview is \(active) now. Restart Robin to turn it \(saved)."
        }
        return "The preview is \(active). Changes apply after you restart Robin."
    }

    func value(_ k: SettingKey) -> SettingValue {
        pending[k] ?? state?.value(k) ?? k.standard
    }
    func isOn(_ k: SettingKey) -> Bool { value(k) == .bool(true) }
    func text(_ k: SettingKey) -> String? { if case .text(let t) = value(k) { t } else { nil } }
    func number(_ k: SettingKey) -> Double? { if case .number(let n) = value(k) { n } else { nil } }

    /// robind can't use what the file has for this key.
    func problem(_ k: SettingKey) -> String? {
        guard pending[k] == nil, let state, state.problem(k) != nil else { return nil }
        // A model that can't be used is not set: the next row of docs/BRAINS.md decides.
        if k == .modelHands || k == .modelAnswers || k == .modelDrawing { return "settings.json has a model here that Robin can’t use, so it ignores it." }
        let fallback: String = switch k {
        case .voiceLanguage: "English"
        case .voiceAccuracy: "standard dictation"
        case .voice: "the best installed voice"
        default: "the standard value"
        }
        let used = switch state.value(k) {
        case .bool(let on): on ? "On" : "Off"
        case .text(let t): AIName(rawValue: t)?.title ?? fallback
        case .null: fallback
        case .number, .list, .object: "the standard value"
        }
        return "settings.json has a value here that Robin can’t use, so it uses \(used)."
    }

    func set(_ k: SettingKey, _ v: SettingValue, bySpeech: Bool = false) {
        if k == .voiceAccuracy {
            guard !bySpeech, case .text(let value) = v, let choice = VoiceAccuracy(rawValue: value),
                  canSelectVoiceAccuracy(choice == .best) else { return }
        }
        if k == .plannerPreview {
            guard !bySpeech, plannerPreviewEditable, case .bool = v else { return }
        }
        if k == .voiceLanguage, case .text(let locale) = v, let english = EnglishVoiceLocale(locale: locale) {
            guard fresh, state?.englishLocales?.values.contains(english) == true else { return }
        }
        guard files != nil, bySpeech || v != value(k) || notes[k.row] != nil else { return }
        if bySpeech { spoken.insert(k) } else { spoken.remove(k) }
        pending[k] = v
        waiting[k] = v
        begin(k.row)
        valuesChanged()
        guard !savingSettings else { return }
        savingSettings = true
        Task { await saveSettings() }
    }

    /// Registers a shortcut with macOS. False: another app has the keys, and the row says so (`keyRefused`).
    var tryKey: (SettingKey, String) -> Bool = { _, _ in true }

    /// The recorder of a shortcut or of the key to hold: nothing is saved that macOS refuses, so the old one stays on.
    func setKey(_ k: SettingKey, _ text: String) {
        guard files != nil, text != (self.text(k) ?? "") || notes[k.row] != nil else { return }
        guard tryKey(k, text) else { return }
        set(k, .text(text))
    }

    /// The keys of this row could not be taken: it says why, and the keys that were on stay on. "Try again" asks for them again.
    func keyRefused(_ k: SettingKey, _ why: String, text: String) {
        end(k.row, .failed(why))
        onRetry(k.row) { m in m.setKey(k, text) }
    }

    /// The rows of the model picker for tasks, and the pick (`model_hands`). The bar draws the same ones.
    var taskModels: [BarPick] { BarPick.rows(state?.choices ?? []) }
    func models(for role: ModelRole) -> [BarPick] { BarPick.rows(state?.choices ?? [], for: role.rawValue) }
    var taskModel: String? { text(.modelHands) }
    func pickTaskModel(_ v: String?) { set(.modelHands, v.map { .text($0) } ?? .null) }

    /// One write at a time. What changes meanwhile goes in the next one.
    private func saveSettings() async {
        guard let files else { return }
        while !waiting.isEmpty {
            let batch = waiting
            waiting = [:]
            let url = files.settings
            let (rev, written, readable) = await onDisk { () -> (String?, Set<SettingKey>, Bool) in
                var rev: String?, done: Set<SettingKey> = []
                for (k, v) in batch {
                    do { rev = try SettingsFile.set(k.rawValue, v.json, at: url); done.insert(k) }
                    catch { return (rev, done, (try? SettingsFile.read(url)) != nil) }
                }
                return (rev, done, true)
            }
            for (k, v) in batch where !written.contains(k) && waiting[k] == nil {
                notSaved(k, v, readable: readable)
            }
            guard !written.isEmpty else { continue }
            let ok = await confirmed(rev, \.settingsFile)
            for k in written where waiting[k] == nil {
                if k == .brain { finishSwitch(confirmed: ok); continue }
                spoken.remove(k)
                let confirmed = ok && (k != .plannerPreview || holds(k.row)) &&
                    (k != .voiceAccuracy || (state?.reports(k) == true && state?.value(k) == batch[k]))
                if confirmed { pending[k] = nil }
                end(k.row, confirmed ? .saved : .unconfirmed)
            }
            valuesChanged()
        }
        savingSettings = false
    }

    private func notSaved(_ k: SettingKey, _ v: SettingValue, readable: Bool) {
        let why = readable ? "Robin can’t write to settings.json." : "Robin can’t read settings.json."
        if k == .brain { switching = nil }
        // robind uses what was said until it restarts, so the control keeps showing it.
        let said = spoken.contains(k)
        if !said { pending[k] = nil }
        end(k.row, .failed(said ? "Applies until Robin restarts. \(why)" : "Not saved. \(why)", show: !readable))
        onRetry(k.row) { m in
            if k == .brain, case .text(let t) = v, let a = AIName(rawValue: t) { m.switchTo(a) } else { m.set(k, v, bySpeech: said) }
        }
        valuesChanged()
    }

    // MARK: the AI that answers

    /// The one the radio buttons show.
    var picked: AIName {
        if let switching { return switching }
        if case .text(let t) = value(.brain) { return AIName(rawValue: t) ?? .codex }
        return .codex
    }
    /// ROBIN_BRAIN decides, whatever the file says.
    var brainFixed: Bool { state?.settings.brain.source == "env" }

    func pick(_ a: AIName) {
        guard a != picked, live, !brainFixed, switching == nil, let state else { return }
        if let stops = state.switchStops { sheet = .switchAI(a, stops: stops) } else { switchTo(a) }
    }

    private func switchTo(_ a: AIName) {
        guard files != nil else { return }
        switching = a
        // An editor wrote it while the question was open: nothing to save.
        if value(.brain) == .text(a.rawValue) { return finishSwitch(confirmed: true) }
        set(.brain, .text(a.rawValue))
    }

    private func finishSwitch(confirmed ok: Bool) {
        let a = picked
        guard ok else {
            switching = nil
            return end(.brain, .unconfirmed)
        }
        Task {
            // Back to the AI robind runs with: nothing to restart.
            if waitsForRestart { await restartNow() }
            switching = nil
            pending[.brain] = nil
            end(.brain, waitsForRestart ? nil : .saved)
            if waitsForRestart { tell(a.didNotRestart) }
        }
    }

    /// robind still runs with the AI from before.
    var waitsForRestart: Bool { state?.restartNeeded.contains("brain") ?? false }
    /// The fault of the picked AI that "Restart Robin" solves.
    var didNotRestart: String? { waitsForRestart && !restarting && notes[.brain] == nil ? picked.didNotRestart : nil }

    /// The red text of the picked AI.
    var brainFault: String? { fault(.brain) ?? didNotRestart ?? problem(.brain) }

    /// A button that restarts. It asks first when that stops something.
    func restart(_ r: Restart) {
        // Without a connection the last state says nothing about what runs now.
        if live, let stops = state?.stops { sheet = .restart(r, stops: stops) } else { restartWithoutAsking(r) }
    }

    /// "Restart Robin" in the menu. True when it stops something: then the window opens and asks.
    func asksToRestart() -> Bool {
        guard live, state?.stops != nil else { return false }
        openWindow(tab)
        restart(.app)
        return true
    }

    private func restartWithoutAsking(_ r: Restart) {
        switch r {
        case .robind: Task { await restartNow() }
        case .app: relaunch()
        }
    }

    /// Restarts robind and waits for its first state. After 15 s without one it counts as stopped.
    func restartNow() async {
        guard !restarting else { return }
        restarting = true
        // A new connection alone says nothing: while the old robind ends, the app can reach that one again.
        var back: Bool?
        restartHelper { back = $0 }
        let end = Date().addingTimeInterval(times.restart)
        while Date() < end && back != false && !(back == true && fresh) { try? await Task.sleep(for: .milliseconds(50)) }
        restarting = false
        // Still there means that it was not restarted. A robind that comes later clears this.
        if !fresh { stopped = true }
    }

    func signIn(_ a: AIName, replacingKey: Bool = false) {
        // A second click, before robind said that the sign-in runs.
        guard live, !signInAsked.contains(a) else { return }
        if state?.state(of: a) == .apiKey && !replacingKey { sheet = .replaceKey(a); return }
        signInProblem[a] = nil
        signInAsked.insert(a)
        // robind says how it goes in `settings_state`: signing in, then what the check found. These two it can't say there.
        Task {
            let reply = await request("ai_sign_in", ["ai": a.rawValue], within: times.signIn)
            signInAsked.remove(a)
            guard case .done(false, let code)? = reply else { return }
            let why = code == "busy" ? SettingsModel.signInBusy : code == "timeout" ? "The sign-in took too long. Try again." : nil
            guard let why else { return }
            signInProblem[a] = why
            tell(why)
        }
    }
    /// robind has not answered these yet.
    private var signInAsked: Set<AIName> = []
    static let signInBusy = "Another sign-in is running. Finish or cancel it first."

    // MARK: buttons

    func show(_ row: RowID) { if let files { reveal(row.file(files)) } }

    func perform(_ a: Act) {
        switch a {
        case .allowMicrophone: requestMicrophone()
        case .openMicrophone: openPrivacy("Microphone")
        case .showRules: if let files { reveal(files.rules) }
        case .showSettings: if let files { reveal(files.settings) }
        case .restartRobin: restart(.app)
        case .signIn(let a): signIn(a)
        case .cancelSignIn: Task { _ = await request("ai_sign_in_cancel") }
        case .tryBar: if let w = tryWords { tryBar(w) }
        case .get(let a):
            if let u = URL(string: a == .codex ? "https://developers.openai.com/codex/cli" : "https://code.claude.com/docs/en/setup") { open(u) }
        }
    }

    func openPrivacy(_ pane: String) {
        if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane)") { open(u) }
    }
    func openSoundInput() { if let u = URL(string: "x-apple.systempreferences:com.apple.Sound-Settings.extension?input") { open(u) } }
    func openConnectors() { if let files { open(files.mcp) } }
    func showTeach() { if let files { reveal(files.teach) } }
    func showHistory() { if let files { reveal(files.history) } }
    func showMe() { if let files { reveal(files.me) } }

    func allowScreen() {
        screenAsked = true
        requestScreen()
    }

    // MARK: rules.md

    var rulesReadable: Bool { state.map { !$0.rules.file.broken } ?? false }

    /// robind's list with the changes that are on their way.
    func rules(_ s: RulesFile.Section) -> [SettingsState.Rules.Rule] {
        var list = s == .never ? state?.rules.never ?? [] : state?.rules.askFirst ?? []
        for e in edits {
            switch e.what {
            case .add(let t, s) where !list.contains { $0.text == RulesFile.listed(t) }:
                list.append(.init(text: RulesFile.listed(t), words: addedWords[t] ?? [], app: nil, cut: RulesFile.listed(t) == t ? nil : true))
            case .remove(let t, s, let cut): list.removeAll { $0.isLine(t, cut: cut) }
            default: break
            }
        }
        return list
    }
    /// rules.md has more of these than robind lists.
    func isCut(_ s: RulesFile.Section) -> Bool { rulesReadable && state?.rules.isCut(s) == true }
    /// The words of rules that robind has not listed yet.
    private var addedWords: [String: [String]] = [:]

    var ignoredApps: [String] {
        var list = state?.rules.ignoreApps ?? []
        for e in edits {
            switch e.what {
            case .add(let t, .ignoreApps) where !list.contains(t): list.append(t)
            case .remove(let t, .ignoreApps, _): list.removeAll { $0 == t }
            default: break
            }
        }
        return list
    }

    enum Quiet: Equatable { case unknown, off, on(Int, Int), ranges(Int), unread(Int) }
    var quiet: Quiet {
        guard let r = state?.rules, rulesReadable else { return .unknown }
        for e in edits.reversed() {
            if case .quiet(let t) = e.what { return t.flatMap(SettingsModel.range).map { .on($0, $1) } ?? .off }
        }
        if r.unreadQuiet > 0 { return .unread(r.unreadQuiet) }
        if r.quiet.count > 1 { return .ranges(r.quiet.count) }
        return r.quiet.first.map { .on($0.start, $0.end) } ?? .off
    }
    private static func range(_ s: String) -> (Int, Int)? {
        let n = s.split(whereSeparator: { ":-".contains($0) }).compactMap { Int($0) }
        return n.count == 4 ? (n[0] * 60 + n[1], n[2] * 60 + n[3]) : nil
    }
    private var lastQuiet = (22 * 60, 7 * 60)

    func setQuiet(on: Bool) {
        if case .on(let a, let b) = quiet { lastQuiet = (a, b) }
        edit(.quiet, .quiet(on ? "\(clock(lastQuiet.0))-\(clock(lastQuiet.1))" : nil))
    }
    func setQuiet(from a: Int, to b: Int) { edit(.quiet, .quiet("\(clock(a))-\(clock(b))")) }

    func ignore(_ app: String) {
        guard !ignoredApps.contains(where: { sameName($0, app) }) else { return }
        edit(.apps, .add(app, .ignoreApps))
    }
    func stopIgnoring(_ app: String) { edit(.apps, .remove(app, .ignoreApps)) }
    func removeRule(_ r: SettingsState.Rules.Rule, _ s: RulesFile.Section) {
        // robind marks only the lines that it cut, and one that sends no `busy` is too old to mark any.
        edit(.rules, .remove(r.text, s, cut: r.cut ?? (state?.busy == nil ? nil : false)))
    }

    /// A name with no app on this Mac. False while that is not known.
    func isMissing(_ app: String) -> Bool {
        installedApps.map { list in !list.contains { $0.entry(in: [app]) != nil } } ?? false
    }
    /// The apps that are not on the list, also not under another of their names.
    var appsToIgnore: [String] { (installedApps ?? []).filter { $0.entry(in: ignoredApps) == nil }.map(\.name) }

    func changeDraft(_ change: (inout RuleDraft) -> Void) {
        let old = draft
        var d = draft
        change(&d)
        if d.action.isEmpty && (d.other != old.other || d.app != old.app || !old.action.isEmpty) { d.words = nil }
        guard d != old else { return }
        draft = d
        addWhenChecked = nil
        checkWords()
    }

    /// Asks robind which of the words count, if that is not known.
    private func checkWords() {
        let d = draft
        guard d.action.isEmpty, d.words == nil, !d.other.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        wordCheck?.cancel()
        wordCheck = Task { [times] in
            try? await Task.sleep(for: .seconds(times.wordCheck))
            guard !Task.isCancelled else { return }
            let r = await request("rule_check", ["text": d.line])
            guard !Task.isCancelled else { return }
            wordCheck = nil
            guard case .words(let w)? = r, draft == d else { return }
            draft.words = w
            if addWhenChecked == d { addWhenChecked = nil; addRule() }
        }
    }
    /// Return came before robind had checked the words of this draft.
    private var addWhenChecked: RuleDraft?

    func addRule() {
        if draft.action.isEmpty && draft.words == nil { addWhenChecked = draft }
        guard draft.usable, live, rulesReadable else { return }
        let line = draft.line, section: RulesFile.Section = draft.never ? .never : .askFirst
        addedWords[line] = draft.words ?? draft.action.split(separator: " ").map(String.init)
        draft = RuleDraft()
        // There already: nothing to write.
        if !rules(section).contains(where: { $0.text == RulesFile.listed(line) }) { edit(.rules, .add(line, section)) }
    }

    /// With the changes of this row that could not be written before. Of the quiet hours only the last counts.
    private func edit(_ row: RowID, _ what: RulesEdit) {
        edit(row, all: (row == .quiet ? [] : (notWritten[row] ?? []).filter { $0 != what }) + [what])
    }

    private func edit(_ row: RowID, all: [RulesEdit]) {
        guard files != nil else { return }
        notWritten[row] = nil
        // An older change of this row that robind never confirmed gives way.
        if notes[row] == .unconfirmed { edits.removeAll { $0.row == row } }
        for what in all {
            nextEdit += 1
            let e = Edit(id: nextEdit, row: row, what: what)
            edits.append(e)
            waitingEdits.append(e)
        }
        begin(row)
        guard !savingRules else { return }
        savingRules = true
        Task { await saveRules() }
    }

    private enum Fault: Sendable { case unreadable, unwritable, refused, gone, unclear }

    /// Each edit is made to the file as it is now, so a change made in an editor is kept.
    private func saveRules() async {
        guard let url = files?.rules else { return }
        while !waitingEdits.isEmpty {
            let batch = waitingEdits
            waitingEdits = []
            let what = batch.map(\.what), old = writtenQuiet ?? state?.rules.quiet.first?.text
            let (rev, faults) = await onDisk { SettingsModel.apply(what, oldQuiet: old, to: url) }
            for (i, f) in faults.sorted(by: { $0.key < $1.key }) {
                let e = batch[i]
                edits.removeAll { $0.id == e.id }
                // The same again would be refused again: the file is what helps.
                let again = f != .refused && f != .unclear
                if again { notWritten[e.row] = (e.row == .quiet ? [] : notWritten[e.row] ?? []) + [e.what] }
                end(e.row, .failed(notSavedText(e.row, f), show: !again))
                onRetry(e.row) { $0.edit(e.row, all: $0.notWritten[e.row] ?? []) }
            }
            let written = batch.indices.filter { faults[$0] == nil }.map { batch[$0] }
            guard !written.isEmpty else { continue }
            if case .quiet(let t)? = written.last(where: { if case .quiet = $0.what { true } else { false } })?.what { writtenQuiet = .some(t) }
            let ok = await confirmed(rev, \.rules.file)
            for row in Set(written.map(\.row)) where !waitingEdits.contains(where: { $0.row == row }) && !faults.contains(where: { batch[$0.key].row == row }) {
                let mine = written.filter { $0.row == row }
                // Of two changes to the quiet hours only the last counts.
                let good = ok && (row == .quiet ? Array(mine.suffix(1)) : mine).allSatisfy { state?.has($0.what) == true }
                if good { edits.removeAll { $0.row == row } }
                end(row, good ? .saved : .unconfirmed)
            }
        }
        savingRules = false
    }

    nonisolated private static func apply(_ edits: [RulesEdit], oldQuiet: String?, to url: URL) -> (rev: String?, faults: [Int: Fault]) {
        func all(_ f: Fault) -> [Int: Fault] { Dictionary(uniqueKeysWithValues: edits.indices.map { ($0, f) }) }
        guard let before = try? SettingsFile.text(url)?.text ?? "" else { return (nil, all(.unreadable)) }
        var text = before, quiet = oldQuiet, faults: [Int: Fault] = [:]
        for (i, e) in edits.enumerated() {
            do {
                switch e {
                case .add(let t, let s): text = try RulesFile.add(t, to: s, in: text)
                case .remove(let t, let s, let cut): text = try RulesFile.remove(t, from: s, in: text, cut: cut)
                case .quiet(let new):
                    text = try RulesFile.setQuiet(old: quiet, new: new, in: text)
                    quiet = new
                }
            } catch RulesFile.Problem.gone {
                // A line to remove that is not there any more: done.
                if case .remove = e { continue }
                faults[i] = .gone
            } catch RulesFile.Problem.unclear { faults[i] = .unclear } catch { faults[i] = .refused }
        }
        let data = Data(text.utf8)
        if faults.count < edits.count && text != before {
            do { try SettingsFile.write(data, to: url, mode: nil) } catch { return (nil, all(.unwritable)) }
        }
        return (SettingsFile.rev(data), faults)
    }

    private func notSavedText(_ row: RowID, _ f: Fault) -> String {
        switch f {
        case .unreadable: return "Not saved. Robin can’t read rules.md."
        case .refused: return "Not saved. rules.md can’t hold this line."
        case .gone: return "Not saved. rules.md changed outside this window."
        case .unclear: return "Not removed. More than one line in rules.md starts like this."
        case .unwritable where row == .quiet:
            if case .on(let a, let b) = quiet { return "Not saved. The old hours still apply: \(clock(a)) to \(clock(b))." }
            return "Not saved. Quiet hours are still off."
        case .unwritable: return "Not saved. Robin can’t write to rules.md."
        }
    }

    // MARK: apps.md

    /// What is typed for one app. Nothing is written before "Save".
    struct AppDraft: Equatable, Sendable {
        var id: String
        var text = ""
        /// The notes the user saw when the edit began. nil: the app was not in the file.
        var base: [String]?
        var saving = false
        /// apps.md has this app otherwise than when the edit began.
        var conflict = false

        var notes: [String] { AppNotes.notes(of: text) }
        /// What stops a save, as words.
        var problem: String? { AppNotes.check(notes).map(AppNotes.words) }
        var usable: Bool { problem == nil && !saving && !conflict }
    }

    /// Reads apps.md. It never writes: the file is created by the first "Save", and not before.
    func loadApps() {
        guard let files else { return }
        Task {
            let r = await onDisk { SettingsModel.readAppNotes(files.apps) }
            if !savingApps && r != apps { apps = r }
        }
    }

    nonisolated private static func readAppNotes(_ url: URL) -> AppNotes.Read {
        // A file that is far too big is not read at all.
        var st = stat()
        if stat(url.path, &st) == 0, st.st_size > AppNotes.fileLimit { return .tooBig }
        do {
            guard let (text, _) = try SettingsFile.text(url) else { return .missing }
            return AppNotes.read(text)
        } catch { return .unreadable }
    }

    /// The name the window shows for an app.
    func appTitle(_ id: String) -> String {
        installedApps?.first { !$0.bundleID.isEmpty && AppNotes.same($0.bundleID, id) }?.name ?? id
    }

    /// The apps on this Mac that have no entry yet.
    var appsToAdd: [AppNames] {
        let have = apps?.items ?? []
        var seen: Set<String> = []
        return (installedApps ?? []).filter { a in
            !a.bundleID.isEmpty && !have.contains { AppNotes.same($0.id, a.bundleID) } && seen.insert(a.bundleID.lowercased()).inserted
        }
    }

    /// Entries can be added, changed or removed: there is a file to write, it can be read, and nothing is being written.
    var appsEditable: Bool { files != nil && apps?.editable == true && !savingApps }

    /// "Add app…": the editor opens empty. An app that has an entry opens that one. Not before "Save" does anything change,
    /// because an entry with no note turns off Robin's own.
    func addApp(_ id: String) {
        guard appsEditable, appDraft == nil, AppNotes.isID(id) else { return }
        if let e = apps?.items.first(where: { AppNotes.same($0.id, id) }) { return editApp(e.id) }
        end(.appNotes, nil)
        appDraft = AppDraft(id: id, base: nil)
    }

    func editApp(_ id: String) {
        guard appsEditable, appDraft == nil, let e = apps?.items.first(where: { AppNotes.same($0.id, id) }), e.locked == nil else { return }
        end(.appNotes, nil)
        appDraft = AppDraft(id: e.id, text: e.notes.joined(separator: "\n"), base: e.notes)
    }

    func changeAppDraft(_ text: String) {
        guard appDraft?.saving == false, text != appDraft?.text else { return }
        appDraft?.text = text
    }

    func cancelAppDraft() {
        guard appDraft?.saving == false else { return }
        appDraft = nil
        end(.appNotes, nil)
    }

    func saveApp() {
        guard appsEditable, let files, let d = appDraft, d.usable else { return }
        writeApps(.set(d.id, d.notes, expecting: d.base), files, draft: true)
    }

    /// The question before the notes of an app are deleted.
    func askToRemoveApp(_ id: String) {
        guard appsEditable, appDraft == nil, let e = apps?.items.first(where: { AppNotes.same($0.id, id) }), e.locked != .twice else { return }
        sheet = .removeApp(id: e.id, name: appTitle(e.id), notes: e.notes.count)
    }

    private func removeApp(_ id: String) {
        guard appsEditable, let files, let e = apps?.items.first(where: { AppNotes.same($0.id, id) }) else { return }
        writeApps(.remove(e.id, expecting: e.notes), files, draft: false)
    }

    /// "Use the file": what was typed goes, and the file is read again.
    func useAppFile() {
        guard appDraft?.conflict == true else { return }
        appDraft = nil
        end(.appNotes, nil)
        loadApps()
    }

    /// "Keep mine": what was typed is written over the section as it is now.
    func keepMyApp() {
        guard let files, let d = appDraft, d.conflict, !savingApps else { return }
        Task {
            let fresh = await onDisk { SettingsModel.readAppNotes(files.apps) }
            apps = fresh
            let now = fresh.items.first { AppNotes.same($0.id, d.id) }
            guard fresh.editable, now?.locked == nil else {
                return end(.appNotes, .failed(now?.locked == nil ? "Not saved. Robin can’t use apps.md as it is now." : AppNotes.words(.twice), show: true))
            }
            appDraft?.base = now?.notes
            appDraft?.conflict = false
            saveApp()
        }
    }

    enum AppsWrite: Sendable {
        case written(AppNotes.Read), unchanged(AppNotes.Read), mismatch(AppNotes.Read)
        case refused(AppNotes.Failure), tooBig, unreadable, failed
    }

    /// Reads the file as it is now, makes the one edit and writes it all at once. A change by somebody else to another
    /// section stays. The section itself must be as the user saw it. `read` is the one read of the file, made again just
    /// before the write: a test changes the file between the two.
    nonisolated static func writeApps(_ edit: AppNotes.Edit, to url: URL, read: (URL) throws -> (text: String, rev: String)? = SettingsFile.text) -> AppsWrite {
        var st = stat()
        if stat(url.path, &st) == 0, st.st_size > AppNotes.fileLimit { return .tooBig }
        let current: String, rev: String
        do { (current, rev) = try read(url) ?? ("", "") } catch { return .unreadable }
        let out: String
        switch AppNotes.apply(edit, to: current) {
        case .failure(let f): return .refused(f)
        case .success(let t): out = t
        }
        if out == current { return .unchanged(readAppNotes(url)) }
        // Written over nothing that was not read: the file is the one that was.
        do {
            guard try read(url)?.rev ?? "" == rev else { return .refused(.changed) }
        } catch { return .unreadable }
        do { try SettingsFile.write(Data(out.utf8), to: url, mode: nil) } catch { return .failed }
        let back = readAppNotes(url)
        let holds: Bool
        switch edit {
        case .set(let id, let notes, _): holds = back.items.first { AppNotes.same($0.id, id) }?.notes == notes
        case .remove(let id, _): holds = !back.items.contains { AppNotes.same($0.id, id) }
        }
        return holds ? .written(back) : .mismatch(back)
    }

    private func writeApps(_ edit: AppNotes.Edit, _ files: RobinFiles, draft: Bool) {
        savingApps = true
        if draft { appDraft?.saving = true }
        begin(.appNotes)
        Task {
            let r = await onDisk { SettingsModel.writeApps(edit, to: files.apps) }
            savingApps = false
            if draft { appDraft?.saving = false }
            @MainActor func failed(_ why: String, show: Bool = false) {
                end(.appNotes, .failed(why, show: show))
                if !show { onRetry(.appNotes) { m in draft ? m.saveApp() : m.retryRemoveApp(edit) } }
            }
            switch r {
            case .written(let back):
                apps = back
                if draft { appDraft = nil }
                end(.appNotes, .saved)
            case .unchanged(let back):
                apps = back
                if draft { appDraft = nil }
                end(.appNotes, nil)
            case .mismatch(let back):
                apps = back
                failed("Robin wrote apps.md, but it doesn’t read back as saved.", show: true)
            case .refused(.changed):
                loadApps()
                if draft { appDraft?.conflict = true; end(.appNotes, nil); tell(AppNotes.words(.changed)) }
                else { failed("Not removed. \(AppNotes.words(.changed))", show: true) }
            case .refused(let f): loadApps(); failed(draft ? AppNotes.words(f) : "Not removed. \(AppNotes.words(f))", show: f == .twice)
            case .tooBig: apps = .tooBig; failed("apps.md is over 64 KiB, which is more than Robin reads. Shorten it in the file.", show: true)
            case .unreadable: apps = .unreadable; failed("Not saved. Robin can’t read apps.md.", show: true)
            case .failed: failed("Not saved. Robin can’t write to apps.md.")
            }
        }
    }

    private func retryRemoveApp(_ edit: AppNotes.Edit) {
        guard case .remove(let id, _) = edit else { return }
        removeApp(id)
    }

    // MARK: me.md

    /// The part of a text over the limit, in bytes.
    var meUnread: Int { max(0, meText.trimmingCharacters(in: .whitespacesAndNewlines).utf8.count - meLimit) }
    var meLimit: Int { state?.me.limit ?? 16_384 }

    private enum MeFile: Sendable { case text(String, rev: String), unreadable }
    nonisolated private static func readMe(_ url: URL) -> MeFile {
        do {
            guard let (t, rev) = try SettingsFile.text(url) else { return .text("", rev: "") }
            return .text(t, rev: rev)
        } catch { return .unreadable }
    }

    /// Shows the file, or the text that could not be saved last time. A text that waits to be saved stays.
    private func openMe() {
        guard let files, !meDirty, !savingMe else { return }
        Task {
            let (file, kept) = await onDisk { (SettingsModel.readMe(files.me), try? String(contentsOf: files.draft, encoding: .utf8)) }
            guard !meDirty, !savingMe else { return }
            meLoaded = true
            guard case .text(let t, let rev) = file else { meProblem = .unreadable; return }
            show(t, rev: rev)
            // The first line of a draft names the version of me.md that it was made from.
            guard let kept, let nl = kept.firstIndex(of: "\n") else { return }
            let mine = String(kept[kept.index(after: nl)...])
            // It is in the file already.
            if Data(mine.utf8) == Data(meText.utf8) { return disk.async { try? FileManager.default.removeItem(at: files.draft) } }
            meText = mine
            meBase = String(kept[..<nl])
            meDirty = true
            if meBase != rev { meProblem = .changed } else {
                end(.me, .failed("Not saved yet"))
                onRetry(.me) { $0.saveMeNow() }
            }
        }
    }

    private func show(_ t: String, rev: String) {
        // The text area writes "\n". A file with "\r\n" on every line gets them back when it is saved.
        let lines = t.utf8.count(where: { $0 == 10 }), crlf = t.replacingOccurrences(of: "\r\n", with: "\n")
        meCRLF = lines > 0 && t.utf8.count - crlf.utf8.count == lines
        meText = meCRLF ? crlf : t
        meBase = rev
        meDirty = false
        meProblem = nil
    }

    func editMe(_ t: String) {
        guard meLoaded, meProblem != .unreadable, t != meText else { return }
        meText = t
        meDirty = true
        meTimer?.cancel()
        meTimer = Task { [weak self, times] in
            try? await Task.sleep(for: .seconds(times.meQuiet))
            if !Task.isCancelled { await self?.saveMe() }
        }
    }

    private func saveMeNow() { Task { await saveMe() } }

    private enum MeResult: Sendable { case written(String), nothing, changed, unreadable, failed }

    /// Never writes over a version the text did not come from.
    nonisolated private static func writeMe(_ text: String, base: String, to url: URL) -> MeResult {
        guard case .text(let now, let rev) = readMe(url) else { return .unreadable }
        if rev.isEmpty && text.isEmpty { return .nothing }
        let data = Data(text.utf8)
        // There already: also when Robin quits before it took the answer of its last write.
        if !rev.isEmpty && Data(now.utf8) == data { return .written(rev) }
        guard rev == base else { return .changed }
        do { try SettingsFile.write(data, to: url, mode: nil) } catch { return .failed }
        return .written(SettingsFile.rev(data))
    }

    /// False when the draft could not be written either.
    nonisolated private static func keep(_ text: String, base: String, at url: URL) -> Bool {
        (try? SettingsFile.write(Data("\(base)\n\(text)".utf8), to: url, mode: 0o600)) != nil
    }

    private var meOut: String { meCRLF ? meText.replacingOccurrences(of: "\n", with: "\r\n") : meText }

    private func saveMe() async {
        guard let files, !savingMe else { return }
        savingMe = true
        defer { savingMe = false }
        while meDirty && meProblem == nil {
            meTimer?.cancel()
            begin(.me)
            let out = meOut, base = meBase
            let r = await onDisk { () -> MeResult in
                let r = SettingsModel.writeMe(out, base: base, to: files.me)
                switch r {
                case .written, .nothing: try? FileManager.default.removeItem(at: files.draft)
                default: break
                }
                return r
            }
            // Typed during the write or the wait: that goes in the next round.
            switch r {
            case .written(let rev):
                meBase = rev
                guard meOut == out else { continue }
                meDirty = false
                let ok = await confirmed(rev, \.me.file)
                if !meDirty { end(.me, ok ? .saved : .unconfirmed) }
            case .nothing:
                if meOut == out { meDirty = false }
                end(.me, nil)
            case .changed:
                meProblem = .changed
                end(.me, nil)
                tell(SettingsModel.changedText)
            case .unreadable: return await notSavedMe("Not saved. Robin can’t read me.md.", files)
            case .failed: return await notSavedMe("Not saved. Robin can’t write to me.md.", files)
            }
        }
        if meDirty { await keepDraft(files) }
    }

    private func notSavedMe(_ why: String, _ files: RobinFiles) async {
        end(.me, .failed(why))
        onRetry(.me) { $0.saveMeNow() }
        await keepDraft(files)
    }

    @discardableResult
    private func keepDraft(_ files: RobinFiles) async -> Bool {
        let t = meText, base = meBase
        return await onDisk { SettingsModel.keep(t, base: base, at: files.draft) }
    }

    /// The question about me.md can't be answered now. With the text in the draft, `openMe` asks again once the file can be
    /// read.
    private func cantReadMe(_ files: RobinFiles) async {
        meProblem = .unreadable
        if await keepDraft(files) { meDirty = false; openMe() }
    }

    static let changedText = "me.md changed outside this window."

    /// "Use the file": what was typed here goes.
    func useFile() {
        guard let files, meProblem == .changed else { return }
        Task {
            let file = await onDisk { () -> MeFile in
                let f = SettingsModel.readMe(files.me)
                if case .text = f { try? FileManager.default.removeItem(at: files.draft) }
                return f
            }
            guard case .text(let t, let rev) = file else { return await cantReadMe(files) }
            show(t, rev: rev)
        }
    }

    /// "Keep mine": written over the version that is there now.
    func keepMine() {
        guard let files, meProblem == .changed else { return }
        Task {
            guard case .text(_, let rev) = await onDisk({ SettingsModel.readMe(files.me) }) else { return await cantReadMe(files) }
            meBase = rev
            meProblem = nil
            await saveMe()
        }
    }

    /// Robin quits: what was changed and typed goes to the disk before this returns. The question to ask when a part of it is
    /// nowhere on it.
    func saveBeforeQuit() -> Question? {
        guard let files else { return nil }
        let lost = [changesBeforeQuit(files), meBeforeQuit(files) ? nil : ("About you", "Robin can’t write your text to me.md or anywhere else on this Mac.")].compactMap { $0 }
        if lost.isEmpty { return nil }
        return Question(title: "Quit without saving \(lost.map(\.0).joined(separator: " and "))?", text: lost.map(\.1).joined(separator: " "), button: "Quit")
    }

    /// What waits behind a change that robind has not confirmed. nil: all of it is written. It stays in line: when the quit
    /// is cancelled, writing it once more changes nothing.
    private func changesBeforeQuit(_ files: RobinFiles) -> (String, String)? {
        let values = waiting, what = waitingEdits.map(\.what), old = writtenQuiet ?? state?.rules.quiet.first?.text
        if values.isEmpty && what.isEmpty { return nil }
        let (set, faults) = disk.sync {
            (values.allSatisfy { (try? SettingsFile.set($0.key.rawValue, $0.value.json, at: files.settings)) != nil },
             what.isEmpty ? [:] : SettingsModel.apply(what, oldQuiet: old, to: files.rules).faults)
        }
        for (i, e) in what.enumerated() where faults[i] == nil { if case .quiet(let t) = e { writtenQuiet = .some(t) } }
        let bad = (set ? [] : ["settings.json"]) + (faults.isEmpty ? [] : ["rules.md"])
        return bad.isEmpty ? nil : ("your last changes", "Robin couldn’t save them in \(bad.joined(separator: " and ")).")
    }

    private func meBeforeQuit(_ files: RobinFiles) -> Bool {
        guard meDirty else { return true }
        let out = meOut, base = meBase, shown = meText, blocked = meProblem != nil
        return disk.sync {
            if !blocked {
                switch SettingsModel.writeMe(out, base: base, to: files.me) {
                case .written, .nothing:
                    try? FileManager.default.removeItem(at: files.draft)
                    return true
                default: break
                }
            }
            return SettingsModel.keep(shown, base: base, at: files.draft)
        }
    }

    // MARK: agents, login

    func alerts(_ row: RowID) -> String? { row == .claudeCode ? agents?.claude : agents?.codex }
    private var pendingAgents: [RowID: Bool] = [:]
    func alertsOn(_ row: RowID) -> Bool { pendingAgents[row] ?? (alerts(row) == "on") }

    func setAlerts(_ row: RowID, _ on: Bool) {
        guard pendingAgents[row] == nil else { return }
        pendingAgents[row] = on
        agentsChanged.remove(row)
        begin(row)
        Task {
            let ok = await setAgent(row == .claudeCode ? "claude" : "codex", on)
            let now = await readAgents()
            pendingAgents[row] = nil
            agents = now
            if ok {
                agentsChanged.insert(row)
                end(row, nil)
                tell("Applies to new sessions")
            } else {
                end(row, .failed("Not saved. Robin can’t change its settings file."))
                onRetry(row) { $0.setAlerts(row, on) }
            }
        }
    }

    func setOpenAtLogin(_ on: Bool) {
        setLogin(on)
        login = readLogin()
        if (login == .on) == on || login == .needsApproval { end(.login, nil) } else {
            end(.login, .failed("Not saved. macOS didn’t accept it."))
            onRetry(.login) { $0.setOpenAtLogin(on) }
        }
    }

    /// From the menu, which has no place for the row's text.
    func toggleLogin() {
        setOpenAtLogin(login != .on)
        // Turned off in System Settings before: only the user can allow it again, there.
        if login == .needsApproval { openLoginSettings() } else if case .failed = notes[.login] { openWindow(.general) }
    }

    // MARK: names and activity

    func showNames() {
        sheet = .names
        loadNames()
    }

    func loadNames() {
        names = nil
        namesProblem = nil
        Task {
            if case .names(let list, let more)? = await request("people_list") { names = (list, more) } else { namesProblem = "Robin hasn’t answered." }
        }
    }

    /// The button of a question was pressed.
    func confirm(_ s: Sheet) {
        sheet = nil
        switch s {
        case .switchAI(let a, _): switchTo(a)
        case .restart(let r, _): restartWithoutAsking(r)
        case .replaceKey(let a): signIn(a, replacingKey: true)
        case .names, .provider: break
        case .removeApp(let id, _, _): removeApp(id)
        case .forget(let name):
            sheet = .names
            Task {
                let r = await request("people_forget", ["name": name])
                loadNames()
                // `not_found`: gone already, which is what was asked.
                if case .done(let ok, let code)? = r, ok || code == "not_found" { return }
                namesProblem = r == nil ? SettingsModel.noAnswer : "Not forgotten. Robin can’t write its files."
                tell(namesProblem ?? "")
            }
        case .clearNames: remove("people_clear", .people, "Not cleared. Robin can’t write its files.")
        case .eraseActivity: remove("activity_erase", .activity, "Not erased. Robin can’t write its files.")
        }
    }

    /// Cancel, Return or Esc.
    func cancelSheet() {
        if case .forget = sheet { sheet = .names } else { sheet = nil }
    }

    static let noAnswer = "Robin hasn’t confirmed it."

    private func remove(_ type: String, _ row: RowID, _ failed: String) {
        begin(row)
        Task {
            // The new count in `settings_state` shows that it worked.
            if case .done(let ok, _)? = await request(type) { if ok { end(row, nil); return }; end(row, .failed(failed)) }
            else { end(row, .failed(SettingsModel.noAnswer)) }
            onRetry(row) { $0.remove(type, row, failed) }
        }
    }
}

extension SettingKey {
    /// What applies while nothing is known.
    var standard: SettingValue {
        switch self {
        case .brain: .text("codex")
        case .voice, .voiceLanguage: .null
        case .voiceAccuracy: .text("apple")
        case .speakAnswers, .rememberPeople: .bool(true)
        case .ambientHelp, .notificationSummaries: .bool(false)
        case .modelHands, .modelAnswers, .modelDrawing, .claudePath, .codexPath, .dotAddress, .dotFrom, .dotConfirmed: .null
        case .modelFallback, .keepDrawings, .plannerPreview: .bool(false)
        case .instantCommands: .bool(true)
        case .effort, .screenshots: .text("auto")
        case .providers: .object([:])
        case .speechPauseMs: .number(700)
        case .maxSteps: .number(40)
        case .takeOver: .text("wait")
        case .screenshotWidth: .number(1280)
        case .pointerSpeed: .text("instant")
        case .shortcut: .text("ctrl+alt+space")
        case .talkKey: .text("")
        case .dotChannel: .text("link")
        }
    }
}

extension SettingsState {
    func value(_ k: SettingKey) -> SettingValue {
        switch k {
        case .brain: .text(settings.brain.value)
        case .voice: settings.voice.value.map { .text($0) } ?? .null
        case .speakAnswers: .bool(settings.speakAnswers.value)
        case .ambientHelp: .bool(settings.ambientHelp.value)
        case .notificationSummaries: .bool(settings.notificationSummaries.value)
        case .rememberPeople: .bool(settings.rememberPeople.value)
        case .modelHands: pick(models?.hands)
        case .modelAnswers: pick(models?.answers)
        case .modelDrawing: pick(models?.drawing)
        case .plannerPreview: .bool(handsPlanner?.saved.value ?? false)
        default: settings.newer[k]?.value ?? k.standard
        }
    }

    /// robind sends this key. An older one does not, and then the app can neither show nor confirm it.
    func reports(_ k: SettingKey) -> Bool {
        switch k {
        case .brain, .voice, .speakAnswers, .ambientHelp, .notificationSummaries, .rememberPeople: true
        case .modelHands, .modelAnswers, .modelDrawing: models != nil
        default: settings.newer[k] != nil
        }
    }

    func problem(_ k: SettingKey) -> String? {
        switch k {
        case .brain: settings.brain.problem
        case .voice: settings.voice.problem
        case .speakAnswers: settings.speakAnswers.problem
        case .ambientHelp: settings.ambientHelp.problem
        case .notificationSummaries: settings.notificationSummaries.problem
        case .rememberPeople: settings.rememberPeople.problem
        case .modelHands: models?.hands.problem
        case .modelAnswers: models?.answers.problem
        case .modelDrawing: models?.drawing.problem
        default: settings.newer[k]?.problem
        }
    }

    private func pick(_ m: Model?) -> SettingValue { m?.value.map { .text($0) } ?? .null }

    /// The list from robind shows this edit.
    func has(_ e: RulesEdit) -> Bool {
        func holds(_ line: String, _ s: RulesFile.Section) -> Bool {
            let t = RulesFile.listed(line)
            return switch s {
            case .never: rules.never.contains { $0.text == t }
            case .askFirst: rules.askFirst.contains { $0.text == t }
            case .ignoreApps: rules.ignoreApps.contains { $0.caseInsensitiveCompare(t) == .orderedSame }
            case .quiet: rules.quiet.contains { $0.text == t }
            }
        }
        return switch e {
        // A list that is cut can't show it. That robind read this version of the file is all there is to know then.
        case .add(let t, let s): holds(t, s) || rules.isCut(s)
        case .remove(let t, .never, let cut): !rules.never.contains { $0.isLine(t, cut: cut) }
        case .remove(let t, .askFirst, let cut): !rules.askFirst.contains { $0.isLine(t, cut: cut) }
        case .remove(let t, let s, _): !holds(t, s)
        case .quiet(let t): t.map { holds($0, .quiet) } ?? rules.quiet.isEmpty
        }
    }
}

extension RowID {
    func file(_ f: RobinFiles) -> URL {
        switch self {
        case .quiet, .apps, .rules: f.rules
        case .me: f.me
        case .appNotes: f.apps
        case .activity: f.activity
        case .claudeCode: f.claude
        case .codexAlerts: f.codex
        default: f.settings
        }
    }
    var usesFile: KeyPath<SettingsState, FileState> {
        switch self {
        case .quiet, .apps, .rules: \.rules.file
        case .me: \.me.file
        default: \.settingsFile
        }
    }
}

// MARK: fixture mode (`--settings-fixture`)

extension SettingsModel {
    /// The second field of a fixture, `app`: what macOS and the app say, and the state of single controls.
    struct Fixture: Decodable {
        struct Voice: Decodable { var id: String, name: String }
        struct Agents: Decodable { var claude: String, codex: String, canInstall: Bool }
        struct Saving: Decodable { var state: String, text: String? }
        var mic: Permissions.Mic?
        var micName: String?
        var screen, accessibility, calendarDenied, mailDenied: Bool?
        var screenAsked: Bool?
        var paused, restarting, stopped, offline, focusHeadline: Bool?
        var earsProblem: String?
        var lastHeard: String?
        var level: Float?
        var minuteOfDay: Int?
        var nowMs: Double?
        var me: String?
        var meChanged: Bool?
        var login: LoginState?
        var agents: Agents?
        var agentsChanged: [String]?
        var voices: [Voice]?
        var bestVoice: String?
        var apps: [String]?
        /// `saving`, `saved`, `failed` with its text, or `unconfirmed`, by the name of a row.
        var saves: [String: Saving]?
        /// The words of a rule being written, none of which counts.
        var otherWords: String?
        var asksToClearNames: Bool?
        /// The id of a provider whose sheet is open.
        var providerSheet: String?
        /// The text of apps.md, as it would be read.
        var appsMd: String?
        /// The notes being written for one app: its ID and the typed text.
        var appDraft: AppDraftFixture?
    }
    struct AppDraftFixture: Decodable { var id: String, text: String }

    /// A model that shows a file and does nothing: no closure is set, and without `files` nothing is written.
    static func fixture(_ data: Data) throws -> SettingsModel {
        struct Outer: Decodable { var app: Fixture? }
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        let m = SettingsModel(files: nil), f = try d.decode(Outer.self, from: data).app
        m.state = try SettingsState.decode(data)
        m.meLoaded = true
        guard let f else { return m }
        m.permissions = Permissions(mic: f.mic ?? .allowed, micName: f.micName ?? "", screen: f.screen ?? true, accessibility: f.accessibility ?? true,
                                    calendarDenied: f.calendarDenied ?? false, mailDenied: f.mailDenied ?? false)
        m.screenAsked = f.screenAsked ?? false
        m.paused = f.paused ?? false
        m.restarting = f.restarting ?? false
        m.stopped = f.stopped ?? false
        m.offline = f.offline ?? false
        m.focusHeadline = f.focusHeadline ?? false
        m.earsProblem = f.earsProblem
        m.lastHeard = f.lastHeard
        m.level.value = f.level ?? 0
        if let v = f.minuteOfDay { m.minuteOfDay = v }
        if let v = f.nowMs { m.nowMinute = Int(v / 60_000) }
        m.meText = f.me ?? ""
        m.meProblem = f.meChanged == true ? .changed : nil
        m.login = f.login ?? .off
        m.agents = f.agents.map { AgentState(claude: $0.claude, codex: $0.codex, canInstall: $0.canInstall) }
        m.agentsChanged = Set((f.agentsChanged ?? []).compactMap(RowID.init))
        m.voices = (f.voices ?? []).map { VoiceOption(id: $0.id, name: $0.name) }
        m.bestVoice = f.bestVoice ?? ""
        // "Mail=com.apple.mail": the name, and the bundle ID where there is one.
        m.installedApps = f.apps?.map { a in
            let p = a.split(separator: "=", maxSplits: 1).map(String.init)
            return AppNames(name: p[0], bundleID: p.count > 1 ? p[1] : "")
        }
        for (k, v) in f.saves ?? [:] {
            guard let row = RowID(rawValue: k) else { continue }
            switch v.state {
            case "saving": m.notes[row] = .saving(slow: true)
            case "saved": m.notes[row] = .saved
            case "failed": m.notes[row] = .failed(v.text ?? "")
            default: m.notes[row] = .unconfirmed
            }
        }
        if let w = f.otherWords { m.draft = RuleDraft(action: "", other: w, words: []) }
        if f.asksToClearNames == true, let n = m.state?.people.count { m.sheet = .clearNames(n) }
        if let id = f.providerSheet { m.providerSetup.open(id) }
        if let t = f.appsMd { m.apps = AppNotes.read(t) }
        if let d = f.appDraft {
            let base = m.apps?.items.first { AppNotes.same($0.id, d.id) }?.notes
            m.appDraft = AppDraft(id: d.id, text: d.text, base: base)
        }
        return m
    }
}
