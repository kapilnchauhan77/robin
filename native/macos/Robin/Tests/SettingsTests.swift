import AppKit
import Combine

// Tests of the settings window's model: what robind's message means, what the headline says, and when a change counts as
// saved. robind is played by `FakeRobind`, on files in a temporary folder. No window opens.

/// Answers like robind: it reads the files again and names their versions.
@MainActor
private final class FakeRobind {
    enum Answer { case right, wrongRev, noReplyTo, otherReplyTo, none, late(Double) }
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-settings-\(UUID().uuidString)", isDirectory: true)
    let files: RobinFiles
    var model: SettingsModel
    var answer = Answer.right
    var sent: [[String: Any]] = []
    var busy = false
    /// `busy` and the two AIs of the state, when a test needs others.
    var stops: [String]?
    var ai: [String: Any]?
    /// The AI this process was started with.
    var runs = "codex"
    var restarts = 0
    enum Restart { case works, never, refused, reachesTheOldOneFirst }
    var restart = Restart.works
    /// A robind that applies every key at once and says its models and choices (docs/BRAINS.md). The default is an older one.
    var appliesAtOnce = false
    /// Words that count, for `rule_check`.
    var words: (String) -> [String] = { _ in [] }
    var peopleDone: [String: Any]? = ["ok": true]
    var names = ["Jonas Weber", "Priya Nair"]
    /// Every note there was, by row.
    var seen: [RowID: [Note]] = [:]
    private var watching: AnyCancellable?

    init() throws {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        files = RobinFiles.standard(["HOME": dir.path], support: dir.appendingPathComponent("support", isDirectory: true))
        try FileManager.default.createDirectory(at: files.rules.deletingLastPathComponent(), withIntermediateDirectories: true)
        model = SettingsModel(files: files)
        start()
    }
    func remove() {
        chmod(files.rules.deletingLastPathComponent().path, 0o700)
        try? FileManager.default.removeItem(at: dir)
    }

    /// A new window on the same files, connected.
    func start() {
        model.times = .init(slow: 0.05, saved: 0.2, answer: 0.3, restart: 0.6, lost: 0.1, wordCheck: 0.02, meQuiet: 0.05, signIn: 1)
        model.readPermissions = { _ in Permissions(mic: .allowed) }
        model.refresh()
        model.send = { [weak self] m in self?.sent.append(m); self?.got(m) }
        model.restartHelper = { [weak self] done in
            guard let self else { return }
            restarts += 1
            if restart == .refused { return done(false) }
            model.disconnected()
            if restart == .never { return }
            guard restart == .reachesTheOldOneFirst else { return startAgain(done) }
            model.connected()
            tell()
            Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(200))
                self?.model.disconnected()
                self?.startAgain(done)
            }
        }
        seen = [:]
        watching = model.$notes.sink { [weak self] all in
            guard let self else { return }
            for (row, n) in all where seen[row]?.last != n { seen[row, default: []].append(n) }
        }
        model.connected()
        tell()
    }

    private func startAgain(_ done: (Bool) -> Void) {
        runs = settings()["brain"] as? String ?? "codex"
        model.connected()
        done(true)
        tell()
    }

    private func got(_ m: [String: Any]) {
        let id = m["id"] as? Int ?? -1
        switch m["type"] as? String {
        case "settings_reload":
            switch answer {
            case .right: tell(id)
            case .wrongRev: tell(id, rev: "0000000000000000")
            case .noReplyTo: tell()
            case .otherReplyTo: tell(id + 100)
            case .none: break
            case .late(let s): DispatchQueue.main.asyncAfter(deadline: .now() + s) { [weak self] in MainActor.assumeIsolated { self?.tell(id) } }
            }
        case "rule_check": model.receive(["type": "rule_checked", "id": id, "words": words(m["text"] as? String ?? "")])
        case "people_list": model.receive(["type": "people_names", "id": id, "names": names, "more": 0])
        case "people_forget", "people_clear", "activity_erase":
            guard let d = peopleDone else { return }
            model.receive(d.merging(["type": "settings_done", "id": id]) { a, _ in a })
        default: break
        }
    }

    func settings() -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(contentsOf: files.settings))) as? [String: Any] ?? [:]
    }
    func text(_ u: URL) -> String? { (try? Data(contentsOf: u)).map { String(decoding: $0, as: UTF8.self) } }
    func put(_ s: String, _ u: URL) {
        try? FileManager.default.createDirectory(at: u.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? Data(s.utf8).write(to: u)
    }

    /// The longest list that robind sends.
    var most = 200

    /// The state of the files as they are now.
    func state(_ reply: Int? = nil, rev: String? = nil) -> [String: Any] {
        func file(_ u: URL) -> [String: Any] {
            guard let d = try? Data(contentsOf: u) else { return ["state": "missing", "in_use": "none", "rev": ""] }
            return ["state": "ok", "in_use": "file", "rev": rev ?? SettingsFile.rev(d)]
        }
        var s = Tests.healthy(), v = s["settings"] as! [String: Any]
        let mine = settings()
        for (k, value) in mine { v[k] = ["value": value, "source": "file", "problem": NSNull()] }
        s["settings"] = v
        s["settings_file"] = file(files.settings)
        s["restart_needed"] = appliesAtOnce || (mine["brain"] as? String ?? "codex") == runs ? [] : ["brain"]
        if !appliesAtOnce { s["models"] = nil; s["choices"] = nil }
        s["ai"] = ai ?? ["answering": runs, "codex": ["state": "ready"], "claude": ["state": "ready"]]
        s["work"] = ["busy": busy, "jobs": []] as [String: Any]
        s["busy"] = stops ?? (busy ? ["task"] : [])
        var lists: [String: [String]] = [:], heading = ""
        for line in (text(files.rules) ?? "").split(separator: "\n") {
            if line.hasPrefix("## ") { heading = line.dropFirst(3).lowercased() }
            if line.hasPrefix("- ") { lists[heading, default: []].append(String(line.dropFirst(2))) }
        }
        let long = lists.filter { $0.value.count > most }.keys.map { $0.replacingOccurrences(of: " ", with: "_") }
        lists = lists.mapValues { Array($0.prefix(most)) }
        func rules(_ k: String) -> [[String: Any]] { (lists[k] ?? []).map { ["text": String($0.prefix(200)), "words": ["send"], "app": NSNull()].merging($0.count > 200 ? ["cut": true] : [:]) { a, _ in a } } }
        s["rules"] = ["file": file(files.rules), "never": rules("never"), "ask_first": rules("ask first"), "ignore_apps": lists["ignore apps"] ?? [],
                      "quiet": (lists["quiet hours"] ?? []).map { t -> [String: Any] in
                          let n = t.split { ":-".contains($0) }.map { Int($0)! }
                          return ["text": t, "start": n[0] * 60 + n[1], "end": n[2] * 60 + n[3]]
                      }, "quiet_now": false, "unread_quiet": 0, "unread_when": 0, "cut_lists": long]
        s["me"] = ["file": file(files.me), "bytes": text(files.me)?.utf8.count ?? 0, "limit": 16_384] as [String: Any]
        s["reply_to"] = reply ?? NSNull()
        return s
    }
    func tell(_ reply: Int? = nil, rev: String? = nil) { model.receive(state(reply, rev: rev)) }

    /// The minus beside a rule of the list.
    func removeRule(_ text: String) {
        guard let rule = model.rules(.never).first(where: { $0.text == text }) else { return Tests.check(false, "the rule is listed") }
        model.removeRule(rule, .never)
    }
}

extension Tests {
    static func settingsTests() {
        // The names, rules, texts and values of these tests, in small letters (W13).
        let said = ["jonas", "priya", "passwords", "invoice", "mira", "lisbon", "editor", "mail", "com.example", "22:00", "speak_answers", "ambient_help"]
        logHasNone(of: said, but: ["settings_state not readable"], settingsModelTests)
    }

    private static func settingsModelTests() {
        do {
            try aStateFromANewerRobind()
            aTestRunHasItsOwnFiles()
            try whatTheRowsSay()
            try aRestartAsksFirst()
            try anotherEditorPicksTheSameAI()
            openAtLoginFromTheMenu()
            try appsWithTwoNames()
            try longRules()
            try wordsAreCheckedAgain()
            try anEmptiedTextLeavesNoDraft()
            headlines()
            try savedNeedsRobindsAnswer()
            try robindHasTheLastWord()
            try settingsThatCantBeWritten()
            try changesInARow()
            try switchingTheAI()
            try aSwitchThatStopsNothingAsksNothing()
            try aSignInThatDidNotWork()
            try rulesAreAddedToTheFileAsItIs()
            try aRuleThatIsNotInTheFile()
            try aRuleNeedsAUsableWord()
            try aboutYou()
            try aSlowAnswerHoldsUpNoFile()
            try aboutYouChangedOutside()
            try aboutYouThatCantBeRead()
            try aboutYouThatIsSavedAlready()
            try aQuitWritesWhatWaits()
            try aFailedRuleIsNotForgotten()
            try aListThatIsCut()
            try damagedFilesAreShown()
            try aLostConnection()
            try namesAreForgotten()
        } catch { check(false, "the settings tests could not run: \(error)") }
    }

    /// Runs what waits on the main thread until `done` or for `s` seconds.
    @discardableResult
    static func within(_ s: Double = 3, _ done: () -> Bool = { false }) -> Bool {
        let end = Date().addingTimeInterval(s)
        while !done() {
            if Date() >= end { return false }
            RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.005))
        }
        return true
    }

    static let fixture: [String: Any] = {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("settings_state.json")
        return (try? JSONSerialization.jsonObject(with: Data(contentsOf: url))) as? [String: Any] ?? [:]
    }()

    /// The fixture without its faults: Robin listens.
    static func healthy() -> [String: Any] {
        change(fixture) {
            $0["restart_needed"] = []
            $0["ai"] = ["answering": "codex", "codex": ["state": "ready"], "claude": ["state": "ready"]]
        }
    }
    static func change(_ s: [String: Any], _ f: (inout [String: Any]) -> Void) -> [String: Any] { var s = s; f(&s); return s }
    static func decoded(_ s: [String: Any]) throws -> SettingsState { try SettingsState.decode(JSONSerialization.data(withJSONObject: s)) }

    // W1
    static func aStateFromANewerRobind() throws {
        let s = try decoded(fixture)
        check(s.replyTo == 7 && s.settingsFile.rev == "0f1e2d3c4b5a6978" && s.picked == .codex && s.answering == .claude && s.state(of: .codex) == .limit, "file and AI")
        check(s.settings.ambientHelp.problem == "type" && s.settings.voice.value == nil && s.settings.speakAnswers.value, "settings")
        check(s.busy == ["drawing", "job"] && s.ai.fallback == true && s.rules.never[0].cut == nil, "what a restart stops, and the other AI")
        let old = try decoded(change(fixture) { $0["busy"] = nil; $0["ai"] = change($0["ai"] as! [String: Any]) { $0["fallback"] = nil } })
        check(old.busy == nil && old.ai.fallback == nil && old.rules == s.rules, "an older robind sends neither")
        check(s.rules.cutLists == [] && (try? decoded(change(fixture) { $0["rules"] = change($0["rules"] as! [String: Any]) { $0["cut_lists"] = nil } })) != nil, "nor which lists are cut")
        check(s.rules.never.map(\.app) == ["Mail", nil] && s.rules.askFirst[0].words == ["post", "slack"] && s.rules.quiet[0].end == 420, "rules")
        check(s.connectors.servers.map(\.tools) == [6, 0, 0] && s.work.jobs[0].etaMs == 1_766_500_240_000 && s.activity.lessonConcepts == 23 && s.people.count == 38, "the rest")
        let newer = change(fixture) {
            $0["mood"] = ["value": "sunny"]
            $0["ai"] = ["answering": "claude", "codex": ["state": "moonwalking", "since": 5], "claude": ["state": "ready"]] as [String: Any]
        }
        let n = try decoded(newer)
        check(n.state(of: .codex) == .unknown && n.state(of: .claude) == .ready && n.rules == s.rules, "new words from a newer robind hide nothing else")
        // A key that the contract requires and that is missing must not pass as a default.
        check((try? decoded(change(fixture) { $0["rules"] = nil })) == nil, "half a message is not a state")
        check(SettingsModel(files: nil).receive(change(fixture) { $0["rules"] = nil }), "and it is not for another part of the app")
    }

    static func aTestRunHasItsOwnFiles() {
        check(RobinFiles.test(["HOME": "/Users/mira"]) == nil && RobinFiles.test(["HOME": "/Users/mira", "ROBIN_SETTINGS": " "]) == nil, "none without ROBIN_SETTINGS")
        let f = RobinFiles.test(["HOME": "/Users/mira", "ROBIN_SETTINGS": "/tmp/t/s.json"])
        let all = [f?.settings, f?.rules, f?.me, f?.draft, f?.mcp, f?.teach, f?.history, f?.activity, f?.claude, f?.codex].map { $0?.path ?? "" }
        check(all[0] == "/tmp/t/s.json" && all.allSatisfy { $0.hasPrefix("/tmp/t/") }, "all beside it, none of the user's: \(all)")
    }

    static func whatTheRowsSay() throws {
        // A value of "brain" that robind can't use.
        let r = try FakeRobind()
        defer { r.remove() }
        func brain(_ problem: Any, restart: Bool = false) {
            r.model.receive(change(r.state()) {
                $0["settings"] = change($0["settings"] as! [String: Any]) { $0["brain"] = ["value": "codex", "source": "default", "problem": problem] }
                $0["restart_needed"] = restart ? ["brain"] : []
            })
        }
        brain("value")
        check(r.model.brainFault == "settings.json has a value here that Robin can’t use, so it uses Codex." && r.model.didNotRestart == nil, "the row says so, and offers no restart, which would not help")
        brain("value", restart: true)
        check(r.model.brainFault == "Codex is picked, but Robin didn’t restart." && r.model.didNotRestart != nil, "a restart that is due comes first")
        brain(NSNull())
        check(r.model.brainFault == nil, "a good value")

        // The text below the two AIs.
        func below(_ brain: String, _ fallback: Bool?, hands: Bool = false, picks: (hands: String?, answers: String?) = (nil, nil)) throws -> String {
            try decoded(change(healthy()) {
                $0["settings"] = change($0["settings"] as! [String: Any]) { $0["brain"] = ["value": brain, "source": "file", "problem": NSNull()] }
                $0["ai"] = change($0["ai"] as! [String: Any]) { $0["fallback"] = fallback }
                func model(_ value: String?) -> [String: Any] { ["value": value ?? NSNull(), "source": value == nil ? "default" : "file", "problem": NSNull(), "active": value ?? NSNull()] }
                // The small wire fixture omits Sonnet. Supply its picker row when testing a displayed picker name.
                var choices = $0["choices"] as! [[String: Any]]
                choices.append(["value": "claude/sonnet", "name": "Sonnet", "note": "", "group": "Claude",
                                "ready": true, "why": NSNull(), "roles": ["hands", "answers", "drawing"]])
                $0["choices"] = choices
                $0["models"] = ["hands": model(picks.hands), "answers": model(picks.answers), "drawing": model(nil)]
            }).whoAnswers(handsOnCodex: hands)
        }
        let other = "If the one you pick can’t answer, Robin uses the other."
        check(try below("codex", true) == other + " Tasks that click and type go to Claude first.", "robind has another AI")
        check(try below("codex", true, hands: true) == other, "tasks on Codex")
        check(try below("claude", false) == "Robin uses only Claude." && below("codex", false) == "Robin uses only Codex.", "no promise that robind doesn't keep")
        check(try below("codex", nil).isEmpty, "nor one that it doesn't know of")
        // A model picked for tasks runs them, whatever the first AI for tasks would have been.
        check(try below("codex", true, picks: ("claude/sonnet", nil)) == other + " Tasks that click and type use Sonnet.", "tasks on the pick")
        check(try below("claude", false, hands: true, picks: ("codex/gpt-6.1-terra", nil)) == "Robin uses only Claude. Tasks that click and type use gpt-6.1-terra.", "a pick that is not a row of the picker")
        // A model picked for answers is the one that answers, and it has no other AI unless the fallback is on.
        check(try below("codex", false, picks: (nil, "claude/opus")) == "Answers use Opus. Robin asks no other AI.", "answers on the pick")
        check(try below("codex", true, picks: (nil, "claude/opus")) == "Answers use Opus. If it can’t answer, Robin uses another AI. Tasks that click and type go to Claude first.", "with the fallback")

        // Names of people while Robin learns no new ones.
        let learns = "From Slack, Teams, WhatsApp and Messages. Never what was said."
        check(PrivacyTab.names(.init(state: "off", count: 38)) == "Off. Names saved before stay on this Mac.", "names that are still stored")
        check(PrivacyTab.names(.init(state: "off", count: 0)) == learns && PrivacyTab.names(.init(state: "on", count: 38)) == learns, "nothing stored, or on")
    }

    static func aRestartAsksFirst() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        var relaunched = 0
        r.model.relaunch = { relaunched += 1 }
        func asks(_ what: Restart, _ text: String, at l: Int = #line) {
            r.tell()
            r.model.restart(what)
            check(r.model.sheet?.question == Question(title: "Restart Robin now?", text: text, button: "Restart now"), "asks: \(String(describing: r.model.sheet))", line: l)
            check(r.restarts == 0 && relaunched == 0 && r.model.live, "and nothing has stopped yet", line: l)
        }
        r.stops = ["drawing"]
        asks(.robind, "This stops what Robin is doing: 1 drawing.")
        r.model.cancelSheet()
        check(r.model.sheet == nil && r.restarts == 0, "Cancel")
        r.stops = ["drawing", "task", "job"]
        asks(.app, "This stops what Robin is doing: 1 drawing, 1 task and 1 job.")
        r.stops = ["task"]
        r.ai = ["answering": "codex", "codex": ["state": "ready"], "claude": ["state": "signing_in"]]
        asks(.robind, "This stops what Robin is doing: 1 task. It also stops the sign-in to Claude.")
        // The sign-in alone, and the same question for the other AI.
        r.stops = []
        asks(.robind, "This stops the sign-in to Claude.")
        r.model.cancelSheet()
        r.model.pick(.claude)
        check(r.model.sheet == .switchAI(.claude, stops: "This stops the sign-in to Claude.") && r.settings().isEmpty, "a switch during the sign-in")

        r.model.cancelSheet()
        r.model.restart(.robind)
        if let s = r.model.sheet { r.model.confirm(s) }
        check(within { r.restarts == 1 && r.model.live }, "Restart now")
        r.ai = nil
        r.tell()
        r.model.restart(.app)
        check(r.model.sheet == nil && relaunched == 1, "nothing to stop, nothing to ask")
        r.stops = ["job"]
        r.tell()
        r.model.restart(.app)
        if let s = r.model.sheet { r.model.confirm(s) }
        check(relaunched == 2, "the whole app after the question")
        // "Restart Robin" in the menu, with the window closed.
        var opened = 0
        r.model.openWindow = { _ in opened += 1 }
        check(r.model.asksToRestart() && opened == 1 && relaunched == 2, "the menu opens the window")
        check(r.model.sheet == .restart(.app, stops: "This stops what Robin is doing: 1 job."), "which asks")
        r.model.cancelSheet()
        r.stops = []
        r.tell()
        check(!r.model.asksToRestart() && opened == 1 && r.model.sheet == nil, "with nothing to stop the menu restarts at once")
        r.stops = ["job"]
        r.tell()
        // The last state is no news of a robind that has ended.
        r.model.helperStopped()
        check(!r.model.asksToRestart() && opened == 1, "nor is it for the menu")
        r.model.perform(.restartRobin)
        check(r.model.sheet == nil && relaunched == 3, "a robind that has stopped is started at once")
    }

    static func anotherEditorPicksTheSameAI() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.busy = true
        r.tell()
        r.model.pick(.claude)
        r.put(#"{"brain": "claude"}"#, r.files.settings)
        r.tell()
        if let s = r.model.sheet { r.model.confirm(s) }
        check(within { r.model.switching == nil && r.model.live } && r.restarts == 1, "Switch now ends, with robind on the new AI")
        check(r.model.state?.answering == .claude && !r.model.waitsForRestart && r.model.headline.code != 1, "and the window can be used")
    }

    static func openAtLoginFromTheMenu() {
        let m = SettingsModel(files: nil)
        var now = LoginState.off, opened: [SettingsModel.Tab] = [], system = 0, takes: LoginState? = nil
        m.readLogin = { now }
        m.setLogin = { _ in if let takes { now = takes } }
        m.openWindow = { opened.append($0) }
        m.openLoginSettings = { system += 1 }
        m.toggleLogin()
        check(opened == [.general] && system == 0 && m.fault(.login) == "Not saved. macOS didn’t accept it.", "macOS refused: the window opens where it says so")
        takes = .needsApproval
        m.toggleLogin()
        check(opened == [.general] && system == 1, "macOS asks for an approval: its own settings")
        now = .off
        m.refresh()
        takes = .on
        m.toggleLogin()
        check(m.login == .on && opened == [.general] && system == 1, "it worked: no window")
    }

    // V11: a line that was saved with the name of the app's file.
    static func appsWithTwoNames() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("## Ignore apps\n- Bankly\n- Gone\n", r.files.rules)
        r.tell()
        r.model.readApps = { [AppNames(name: "Bankly2", file: "Bankly"), AppNames(name: "Chatty")] }
        r.model.refreshSlow()
        check(within { r.model.installedApps != nil } && !r.model.isMissing("Bankly") && r.model.isMissing("Gone"), "the app is on this Mac, under its other name")
        check(r.model.appsToIgnore == ["Chatty"], "and it is not offered a second time")
        r.model.ignore("\u{200E}bankly")
        check(r.model.notes[.apps] == nil && r.model.ignoredApps == ["Bankly", "Gone"], "nor added with other invisible characters")
    }

    static func longRules() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        // One rule is as long as what robind lists of a line, and the other starts with it.
        let whole = String(repeating: "invoice ", count: 24) + "invoices"
        check(whole.count == 200, "200 characters")
        r.put("## Never\n- \(whole)\n- \(whole) now\n", r.files.rules)
        r.tell()
        guard let short = r.model.rules(.never).first(where: { $0.cut != true }), let long = r.model.rules(.never).first(where: { $0.cut == true }) else { return check(false, "robind marks the long one") }
        r.model.removeRule(short, .never)
        check(within { r.text(r.files.rules) == "## Never\n- \(whole) now\n" }, "the whole rule goes, not the longer one")
        check(within { r.model.notes[.rules] == .saved } && r.model.rules(.never) == [long], "and the longer one stays in the list")
        r.put("## Never\n- \(whole)\n- \(whole) now\n", r.files.rules)
        r.tell()
        within { r.model.notes[.rules] == nil }
        r.model.removeRule(long, .never)
        check(within { r.text(r.files.rules) == "## Never\n- \(whole)\n" }, "and the longer one alone")
    }

    static func wordsAreCheckedAgain() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.words = { _ in ["send", "invoice"] }
        // robind is away while the rule is typed.
        let robind = r.model.send
        r.model.send = { _ in }
        r.model.times.answer = 60
        r.model.disconnected()
        r.model.changeDraft { $0.action = ""; $0.other = "send invoice" }
        within(0.1)
        check(!r.model.draft.usable, "no answer yet")
        r.model.send = robind
        r.model.connected()
        r.tell()
        check(within { r.model.draft.words == ["send", "invoice"] } && r.model.draft.usable, "Add rule works once robind is back, without another key")
        let asked = r.sent.count { $0["type"] as? String == "rule_check" }
        r.tell()
        within(0.1)
        check(asked == 1 && r.sent.count { $0["type"] as? String == "rule_check" } == 1, "and robind is asked once")
    }

    static func anEmptiedTextLeavesNoDraft() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.model.setVisible(true)
        within { r.model.meLoaded }
        let folder = r.files.me.deletingLastPathComponent().path
        chmod(folder, 0o500)
        r.model.editMe("I am Mira.")
        check(within { r.text(r.files.draft)?.hasSuffix("\nI am Mira.") ?? false }, "a text that can't be saved is kept as a draft")
        r.model.editMe("")
        check(within { r.text(r.files.draft) == nil }, "emptied again, the draft is gone")
        chmod(folder, 0o700)
        r.model.windowClosed()
        r.model = SettingsModel(files: r.files)
        r.start()
        r.model.setVisible(true)
        check(within { r.model.meLoaded } && r.model.meText.isEmpty, "and the text does not come back the next time")
        r.model.setVisible(false)
    }

    // W2
    static func headlines() {
        typealias Facts = Headline.Facts
        func facts(_ edit: (inout [String: Any]) -> Void = { _ in }) -> Facts { Facts(state: try? decoded(change(healthy(), edit)), minuteOfDay: 600) }
        func ai(_ answering: String, _ codex: String, _ claude: String = "ready") -> (inout [String: Any]) -> Void {
            { $0["ai"] = ["answering": answering, "codex": ["state": codex], "claude": ["state": claude]] }
        }
        func rules(_ edit: @escaping (inout [String: Any]) -> Void) -> (inout [String: Any]) -> Void {
            { s in s["rules"] = change(s["rules"] as! [String: Any], edit) }
        }
        func broken(_ inUse: String) -> [String: Any] { ["state": "unreadable", "in_use": inUse, "rev": ""] }
        func expect(_ f: Facts, _ code: Int, _ title: String, _ line: String, _ act: Act? = nil, _ button: String? = nil, at l: Int = #line) {
            let h = Headline.of(f)
            check(h.code == code && h.title == title && h.line == line && h.button?.act == act && h.button?.title == button, "H\(code), got \(h)", line: l)
        }
        let listening = "Robin is listening"
        var f = facts()
        expect(f, 14, listening, "Say “Robin”, then what you want.")
        f.restarting = true
        expect(f, 1, "Restarting…", "")
        f = facts(); f.stopped = true
        expect(f, 2, "Robin has stopped", "Nothing you say is acted on.", .restartRobin, "Restart Robin")
        expect(facts(rules { $0["file"] = broken("none") }), 3, "Robin can’t read rules.md",
               "Until you fix it, Robin asks before every step, saves no names, skips notifications and looks at apps only when you ask, ignored ones too. Quiet hours don’t apply.", .showRules, "Show rules.md")
        expect(facts(rules { $0["file"] = broken("older") }), 4, "Robin can’t read rules.md",
               "The version from before still applies until Robin restarts.", .showRules, "Show rules.md")
        f = facts(); f.mic = .notAsked
        expect(f, 5, "Robin can’t hear you yet", "It needs the microphone to hear its name.", .allowMicrophone, "Allow microphone")
        f.mic = .denied
        expect(f, 6, "Robin can’t hear you", "Turn on Robin under Microphone in System Settings.", .openMicrophone, "Open System Settings")
        f = facts(); f.earsProblem = "The microphone is in use."
        expect(f, 7, "Robin can’t hear you", "The microphone is in use.")
        f = facts(); f.paused = true
        expect(f, 8, "Listening is paused", "Notification summaries still run.")
        f.state?.settings.ambientHelp.value = true
        expect(f, 8, "Listening is paused", "Ambient help and notification summaries still run.")
        f.state?.settings.notificationSummaries.value = false
        expect(f, 8, "Listening is paused", "Ambient help still runs.")
        f.state?.settings.ambientHelp.value = false
        expect(f, 8, "Listening is paused", "")
        expect(facts(ai("none", "ready", "signing_in")), 9, "Finish signing in to Claude", "Your browser is open.", .cancelSignIn, "Cancel sign-in")
        expect(facts(ai("none", "signed_out", "not_installed")), 10, "Robin has no AI to answer with", "Codex is signed out.", .signIn(.codex), "Sign in to Codex")
        expect(facts(ai("none", "out_of_sync", "not_installed")), 10, "Robin has no AI to answer with", "Codex’s sign-in is out of sync.", .signIn(.codex), "Sign in to Codex")
        expect(facts(ai("none", "not_installed", "signed_out")), 10, "Robin has no AI to answer with", "Codex isn’t installed.", .get(.codex), "Get Codex")
        let past = "Robin couldn’t answer last time"
        expect(facts(ai("none", "offline", "offline")), 10, past, "Codex had no internet connection. Ask again.")
        expect(facts(ai("none", "failed")), 10, past, "Codex’s last request failed. Ask again.")
        expect(facts(ai("none", "limit", "signed_out")), 10, past, "Codex was at its limit. Ask again later.")
        expect(facts { $0["settings_file"] = broken("older") }, 11, "Robin can’t read settings.json", "Your last settings still apply.", .showSettings, "Show settings.json")
        expect(facts { $0["settings_file"] = broken("none") }, 11, "Robin can’t read settings.json", "Every setting is at its default, and no names are saved.", .showSettings, "Show settings.json")
        expect(facts(ai("claude", "limit")), 12, listening, "Codex is at its limit, so Claude answers.")
        f = facts(rules { $0["quiet_now"] = true }); f.minuteOfDay = 23 * 60
        expect(f, 13, listening, "Quiet hours until 07:00. Robin still answers you.")

        // Two faults: the one to solve first.
        f = facts(rules { $0["file"] = broken("none") }); f.mic = .denied
        check(Headline.of(f).code == 3, "rules that don't apply come before a microphone that doesn't hear")
        f = facts(ai("none", "signed_out")); f.paused = true
        check(Headline.of(f).code == 8, "a pause comes before an AI that is missing")
        f = facts { ai("claude", "limit")(&$0); $0["settings_file"] = broken("none") }
        check(Headline.of(f).code == 11, "settings that can't be read come before the other AI")

        f = facts(ai("none", "signed_out")); f.offline = true
        check(Headline.of(f).line == "Reconnecting…" && Headline.of(f).button == nil, "without a connection robind can't sign in")
        f = facts(rules { $0["file"] = broken("none") }); f.offline = true
        check(Headline.of(f).button?.act == .showRules, "Finder still shows the file")
        check(Headline.of(Facts()).title == "Starting…", "no state yet")
    }

    // W8
    static func savedNeedsRobindsAnswer() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.model.set(.speakAnswers, .bool(false))
        check(!r.model.isOn(.speakAnswers), "the switch moves at once")
        check(within { r.seen[.speak]?.contains(.saved) ?? false } && r.settings()["speak_answers"] as? Bool == false, "the right version, asked for by us")
        check(within { r.model.notes[.speak] == nil } && !r.model.isOn(.speakAnswers), "then the word goes")

        let wrong: [(FakeRobind.Answer, String)] = [(.wrongRev, "another version"), (.noReplyTo, "a state nobody asked for"), (.otherReplyTo, "an answer to another question"),
                                                    (.none, "no answer"), (.late(0.6), "a late answer")]
        for (a, what) in wrong {
            r.seen = [:]
            r.answer = a
            let on = !r.model.isOn(.speakAnswers)
            r.model.set(.speakAnswers, .bool(on))
            check(within { r.model.notes[.speak] == .unconfirmed }, "\(what): not confirmed")
            within(0.5)
            // The late one says at least what applies, so there is nothing left to check.
            let after: Note? = if case .late = a { nil } else { .unconfirmed }
            check(r.model.notes[.speak] == after && !(r.seen[.speak] ?? []).contains(.saved), "\(what): never saved")
            check(r.model.isOn(.speakAnswers) == on, "\(what): the switch shows what is in the file")
        }
        r.answer = .none
        r.model.set(.speakAnswers, .bool(!r.model.isOn(.speakAnswers)))
        within { r.model.notes[.speak] == .unconfirmed }
        r.answer = .right
        r.model.checkAgain(.speak)
        check(within { r.model.notes[.speak] == .saved }, "Check again finds it")

        // The right version, but another program changed the value meanwhile: that is not our change saved.
        r.seen = [:]
        r.answer = .none
        r.model.set(.rememberPeople, .bool(false))
        check(within { r.model.notes[.people] == .unconfirmed }, "not confirmed yet")
        r.put(#"{"remember_people": true}"#, r.files.settings)
        r.answer = .right
        r.model.checkAgain(.people)
        check(within { r.model.notes[.people] == nil } && r.model.isOn(.rememberPeople) && !r.seen[.people]!.contains(.saved), "the value of the file, without Saved")
    }

    /// A value that waits here must not hide for good what robind says.
    static func robindHasTheLastWord() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        // Not confirmed, and then changed in an editor.
        r.answer = .none
        r.model.set(.speakAnswers, .bool(false))
        check(within { r.model.notes[.speak] == .unconfirmed }, "not confirmed")
        r.put(#"{"speak_answers": true}"#, r.files.settings)
        r.tell()
        check(r.model.isOn(.speakAnswers) && r.model.notes[.speak] == nil, "the switch follows the file")
        r.model.ignore("Passwords")
        check(within { r.model.notes[.apps] == .unconfirmed } && r.model.ignoredApps == ["Passwords"], "a line in rules.md")
        r.put("## Ignore apps\n", r.files.rules)
        r.tell()
        check(r.model.ignoredApps.isEmpty && r.model.notes[.apps] == nil, "the list follows too")
        // A state that comes while the answer is still awaited is not the last word.
        r.answer = .noReplyTo
        r.model.times.answer = 60
        r.model.set(.speakAnswers, .bool(false))
        within { r.sent.last?["type"] as? String == "settings_reload" && r.settings()["speak_answers"] as? Bool == false }
        r.put(#"{"speak_answers": true}"#, r.files.settings)
        r.tell()
        check(!r.model.isOn(.speakAnswers) && r.model.notes[.speak] != nil, "a change that is being saved stays")

        // Said, not written, and then robind starts again and reads the file.
        let v = try FakeRobind()
        defer { v.remove() }
        let folder = v.files.settings.deletingLastPathComponent().path
        chmod(folder, 0o500)
        v.model.receive(["type": "settings_set", "key": "speak_answers", "value": false])
        check(within { v.model.notes[.speak] == .failed("Applies until Robin restarts. Robin can’t write to settings.json.") }, "by voice")
        v.tell()
        check(!v.model.isOn(.speakAnswers) && v.model.notes[.speak] != nil, "it applies while this robind runs")
        v.model.disconnected()
        v.model.connected()
        v.tell()
        check(v.model.isOn(.speakAnswers) && v.model.notes[.speak] == nil, "and no longer once it has started again")
    }

    static func settingsThatCantBeWritten() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("{ \"brain\": ", r.files.settings)
        r.model.set(.speakAnswers, .bool(false))
        check(within { r.model.notes[.speak] == .failed("Not saved. Robin can’t read settings.json.", show: true) }, "broken JSON")
        check(r.model.isOn(.speakAnswers) && r.text(r.files.settings) == "{ \"brain\": ", "the switch goes back and the file stays as it is")
        // Said, so robind has it in memory: the switch must not say the opposite of what Robin does.
        r.model.receive(["type": "settings_set", "key": "speak_answers", "value": false])
        check(within { r.model.notes[.speak] == .failed("Applies until Robin restarts. Robin can’t read settings.json.", show: true) } && !r.model.isOn(.speakAnswers), "by voice")

        r.put("{}", r.files.settings)
        let folder = r.files.settings.deletingLastPathComponent().path
        chmod(folder, 0o500)
        r.model.set(.ambientHelp, .bool(true))
        check(within { r.model.notes[.ambient] == .failed("Not saved. Robin can’t write to settings.json.") } && !r.model.isOn(.ambientHelp), "a folder that can't be written")
        r.model.setQuiet(from: 1380, to: 390)
        check(within { r.model.notes[.quiet] == .failed("Not saved. Quiet hours are still off.") } && r.model.quiet == .off, "rules.md too")
        chmod(folder, 0o700)
        r.model.tryAgain(.ambient)
        check(within { r.seen[.ambient]?.last == .saved } && r.settings()["ambient_help"] as? Bool == true, "Try again")
        r.model.tryAgain(.quiet)
        check(within { r.seen[.quiet]?.last == .saved } && r.model.quiet == .on(1380, 390), "Try again for the quiet hours")
    }

    static func changesInARow() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        for on in [false, true, false] { r.model.set(.speakAnswers, .bool(on)) }
        r.model.set(.voice, .text("com.example.voice.Ava"))
        check(within { r.seen[.speak]?.last == .saved && r.seen[.voice]?.last == .saved }, "both rows")
        check(r.settings()["speak_answers"] as? Bool == false && r.settings()["voice"] as? String == "com.example.voice.Ava", "the last value of each")
        r.model.set(.voice, .null)
        check(within { r.settings()["voice"] is NSNull }, "best installed")
        // A change made while the one before waits for robind.
        r.answer = .late(0.1)
        r.model.setQuiet(from: 1320, to: 420)
        within(0.05)
        r.model.setQuiet(from: 1320, to: 360)
        check(within { r.model.notes[.quiet] == .saved } && r.model.quiet == .on(1320, 360), "the later hours")
        check(r.text(r.files.rules)?.contains("22:00-06:00") == true && r.text(r.files.rules)?.contains("07:00") == false, "one range in the file")
        r.model.setQuiet(on: false)
        check(within { r.model.notes[.quiet] == .saved } && r.model.quiet == .off, "off")
        within { r.model.notes[.quiet] == nil }
        r.model.setQuiet(on: true)
        check(r.model.quiet == .on(1320, 360), "on again with the hours from before")
    }

    static func switchingTheAI() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.busy = true
        r.tell()
        r.model.pick(.claude)
        check(r.model.sheet == .switchAI(.claude, stops: "This stops what Robin is doing: 1 task.") && r.settings().isEmpty && r.model.picked == .codex, "a running task is not stopped without a question")
        r.model.confirm(.switchAI(.claude, stops: "This stops what Robin is doing: 1 task."))
        check(within { r.model.notes[.brain] == .saved } && r.restarts == 1 && r.settings()["brain"] as? String == "claude", "written, then restarted")
        check(r.model.picked == .claude && r.model.live && !r.model.waitsForRestart, "and robind runs with it")

        r.busy = false
        r.tell()
        r.restart = .never
        r.model.pick(.codex)
        check(within { r.model.headline.code == 1 } && !r.model.live, "Restarting…")
        check(within { r.model.headline.code == 2 }, "a robind that does not come back has stopped")
        check(!(r.model.notes[.brain] == .saved), "and nothing says Saved")
        r.runs = "codex"
        r.model.connected()
        r.tell()
        check(r.model.headline.code == 14 && r.model.live, "a late start counts")

        // While the old robind ends the app can reach it once more: it still runs with the AI from before.
        r.restart = .reachesTheOldOneFirst
        r.model.pick(.claude)
        within { r.restarts == 3 }
        within(0.1)
        check(r.model.headline.code == 1, "the old robind is not the new one")
        check(within { r.model.notes[.brain] == .saved } && r.model.state?.answering == .claude, "the new one is")

        // The answer ends the waiting.
        r.model.times.restart = 60
        r.restart = .refused
        r.model.pick(.codex)
        check(within { r.restarts == 4 && r.model.switching == nil } && !r.model.stopped && r.model.live, "a robind that is still there has not stopped")
        check(r.model.waitsForRestart && r.model.headline.line == "Codex is picked, but Robin didn’t restart." && r.model.notes[.brain] == nil, "and the headline says what happened")
    }

    /// robind applies a pick to the next request: nothing stops, so nothing is asked. Only an older one restarts.
    static func aSwitchThatStopsNothingAsksNothing() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.appliesAtOnce = true
        r.busy = true
        r.tell()
        r.model.pick(.claude)
        check(r.model.sheet == nil && within { r.model.notes[.brain] == .saved } && r.settings()["brain"] as? String == "claude", "a running task is no reason to ask")
        check(r.restarts == 0 && r.model.picked == .claude && r.model.live, "robind was not restarted")
        // The restart button still tells what a restart stops.
        r.model.restart(.robind)
        check(r.model.sheet == .restart(.robind, stops: "This stops what Robin is doing: 1 task."), "a restart does")
    }

    static func aSignInThatDidNotWork() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        func now(_ codex: String, _ claude: String) {
            r.model.receive(change(r.state()) { $0["ai"] = ["answering": "none", "codex": ["state": codex], "claude": ["state": claude]] })
        }
        func press(_ a: AIName, _ code: String) {
            r.sent = []
            r.model.signIn(a)
            within { !r.sent.isEmpty }
            r.model.receive(["type": "settings_done", "id": r.sent.first?["id"] as? Int ?? -1, "ok": false, "code": code])
            within(0.05)
        }
        now("signing_in", "signed_out")
        press(.claude, "busy")
        check(r.model.signInProblem == [.claude: "Another sign-in is running. Finish or cancel it first."], "another sign-in runs: \(r.model.signInProblem)")
        now("signing_in", "signed_out")
        check(r.model.signInProblem[.claude] != nil, "it still runs")
        now("signed_out", "signed_out")
        check(r.model.signInProblem.isEmpty, "it is over")

        r.sent = []
        r.model.signIn(.codex)
        r.model.signIn(.codex)
        within(0.05)
        check(r.sent.count == 1, "a double click is one sign-in: \(r.sent)")
        r.model.receive(["type": "settings_done", "id": r.sent.first?["id"] as? Int ?? -1, "ok": false, "code": "busy"])
        within(0.05)
        check(r.model.signInProblem[.codex] != nil, "one that robind still runs from before")
        now("signed_out", "signed_out")
        check(r.model.signInProblem.isEmpty, "none runs any more")

        press(.codex, "timeout")
        now("signed_out", "signed_out")
        check(r.model.signInProblem == [.codex: "The sign-in took too long. Try again."], "the state after it does not hide why")
        press(.codex, "cancelled")
        check(r.model.signInProblem.isEmpty, "a new try starts clean, and the user knows of a cancel")
        press(.codex, "timeout")
        now("ready", "signed_out")
        check(r.model.signInProblem.isEmpty, "signed in after all, in Terminal")
    }

    static func rulesAreAddedToTheFileAsItIs() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("# My rules\n", r.files.rules)
        r.tell()
        // Changed in an editor, and robind has not said so yet.
        r.put("# My rules\n## never\n- delete\n", r.files.rules)
        r.model.changeDraft { $0.app = "Mail" }
        r.model.addRule()
        check(r.model.rules(.never).map(\.text) == ["send in `Mail`"] && r.model.draft == RuleDraft(), "listed at once, and the pickers start again")
        check(within { r.model.notes[.rules] == .saved }, "saved")
        check(r.model.rules(.never).map(\.text).contains("delete") && r.text(r.files.rules)!.hasPrefix("# My rules\n## never\n- delete\n"), "the editor's rule is still there")
        r.removeRule("send in `Mail`")
        check(within { r.model.notes[.rules] == .saved && r.model.rules(.never).map(\.text) == ["delete"] }, "removed")
        let before = r.text(r.files.rules)
        r.model.changeDraft { $0.action = "delete" }
        r.model.addRule()
        within(0.1)
        check(r.text(r.files.rules) == before, "a rule that is there is not written twice")

        r.model.ignore("Passwords")
        check(within { r.model.notes[.apps] == .saved } && r.model.ignoredApps == ["Passwords"], "an ignored app")
        r.model.ignore("passwords")
        check(r.model.ignoredApps == ["Passwords"], "robind compares names without case")
        r.model.stopIgnoring("Passwords")
        check(within { r.model.ignoredApps.isEmpty && r.model.notes[.apps] == .saved }, "no longer ignored")

        // An editor took the range away that the pickers still show.
        r.put("## Quiet hours\n- 22:00-07:00\n", r.files.rules)
        r.tell()
        r.put("## Quiet hours\n", r.files.rules)
        r.model.setQuiet(from: 1380, to: 420)
        check(within { r.model.notes[.quiet] == .failed("Not saved. rules.md changed outside this window.") }, "not put back")
        check(r.text(r.files.rules) == "## Quiet hours\n", "and the editor's file stays")

        // A file that is there but not text must not be replaced by a new one with one rule.
        try Data([0xFF, 0xFE, 0x2D]).write(to: r.files.rules)
        r.model.ignore("Bankly")
        check(within { r.model.notes[.apps] == .failed("Not saved. Robin can’t read rules.md.") } && r.model.ignoredApps.isEmpty, "not text")
        check((try? Data(contentsOf: r.files.rules)) == Data([0xFF, 0xFE, 0x2D]), "and the file is not touched")
    }

    static func aRuleThatIsNotInTheFile() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("## Never\n- delete\n", r.files.rules)
        r.tell()
        r.put("## Never\n- delete invoice\n", r.files.rules)
        r.removeRule("delete")
        check(within { r.model.notes[.rules] == .saved }, "a line that is gone already needs no removing")
        check(r.model.rules(.never).map(\.text) == ["delete invoice"] && r.text(r.files.rules) == "## Never\n- delete invoice\n", "the editor's own line stays, and is listed")

        // robind lists the first 200 characters of a line.
        r.put("", r.files.rules)
        r.tell()
        let long = String(repeating: "invoice ", count: 30) + "now"
        r.words = { _ in ["invoice"] }
        r.model.changeDraft { $0.action = ""; $0.other = long }
        within { r.model.draft.usable }
        r.model.addRule()
        check(r.model.rules(.never).map(\.text) == [String(long.prefix(200))], "a long rule is listed as robind will list it")
        check(within { r.model.notes[.rules] == .saved } && r.text(r.files.rules)?.contains(long) == true, "saved whole")
        check(r.model.rules(.never).count == 1, "and listed once")
        r.removeRule(String(long.prefix(200)))
        check(within { r.model.rules(.never).isEmpty && r.model.notes[.rules] == .saved } && r.text(r.files.rules)?.contains("invoice") == false, "and removed whole")

        // Two lines with the same first 200 characters.
        let two = "## Never\n- \(long) one\n- \(long) two\n"
        r.put(two, r.files.rules)
        r.tell()
        r.removeRule(String(long.prefix(200)))
        check(within { r.model.notes[.rules] == .failed("Not removed. More than one line in rules.md starts like this.", show: true) } && r.text(r.files.rules) == two, "which one is meant can't be told: the file is offered")
    }

    static func aRuleNeedsAUsableWord() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.words = { $0.contains("invoice") ? ["send", "invoice"] : [] }
        r.model.changeDraft { $0.action = ""; $0.other = "do anything" }
        check(within { r.model.draft.words == [] } && !r.model.draft.usable, "robind finds no word that counts")
        r.model.addRule()
        check(r.text(r.files.rules) == nil, "so there is nothing to add")
        r.model.changeDraft { $0.other = "send invoice" }
        check(!r.model.draft.usable, "not before robind has looked at the new text")
        check(within { r.model.draft.usable }, "two words that count")
        r.model.changeDraft { $0.never = false }
        r.model.addRule()
        check(within { r.model.notes[.rules] == .saved } && r.model.rules(.askFirst).map(\.text) == ["send invoice"], "added to Ask first")

        // Return right after the last key.
        r.model.changeDraft { $0.action = ""; $0.other = "send this invoice" }
        r.model.addRule()
        check(within { r.model.rules(.never).map(\.text) == ["send this invoice"] } && r.model.draft == RuleDraft(), "added as soon as robind has looked at the words")
        r.model.changeDraft { $0.action = ""; $0.other = "send an invoice" }
        r.model.addRule()
        r.model.changeDraft { $0.other = "send an invoice to" }
        within { r.model.draft.usable }
        within(0.1)
        check(r.model.rules(.never).count == 1 && r.model.draft.other == "send an invoice to", "but not when the user types on")
    }

    static func aboutYou() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("I am Mira.\r\nMy team is Jonas.\r\n", r.files.me)
        r.tell()
        r.model.setVisible(true)
        check(within { r.model.meLoaded } && r.model.meText == "I am Mira.\nMy team is Jonas.\n", "the file is shown")
        r.model.editMe("I am Mira.\nMy team is Sam.\n")
        check(within { r.model.notes[.me] == .saved } && r.text(r.files.me) == "I am Mira.\r\nMy team is Sam.\r\n", "saved, with the line ends of the file")
        // Closing the window and quitting don't wait for the pause after the last key.
        r.model.times.meQuiet = 60
        r.model.editMe("I am Mira.\n")
        r.model.windowClosed()
        check(within { r.text(r.files.me) == "I am Mira.\r\n" }, "saved when the window closes")
        within { r.model.notes[.me] == .saved }
        r.model.editMe("I live in Lisbon.\n")
        check(r.model.saveBeforeQuit() == nil && r.text(r.files.me) == "I live in Lisbon.\r\n", "saved before Robin quits")
        r.model.editMe(String(repeating: "é", count: 8193))
        check(r.model.meUnread == 2, "the limit counts bytes")
        let folders = [r.files.me, r.files.draft].map { $0.deletingLastPathComponent().path }
        try FileManager.default.createDirectory(atPath: folders[1], withIntermediateDirectories: true)
        folders.forEach { chmod($0, 0o500) }
        check(r.model.saveBeforeQuit() == Question(title: "Quit without saving About you?", text: "Robin can’t write your text to me.md or anywhere else on this Mac.", button: "Quit"), "a text that is on no disk is not lost without a question")
        folders.forEach { chmod($0, 0o700) }
    }

    static func aSlowAnswerHoldsUpNoFile() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("I am Mira.", r.files.me)
        r.tell()
        r.model.times.meQuiet = 60
        let apps = DispatchSemaphore(value: 0)
        r.model.readApps = { _ = apps.wait(timeout: .now() + 6); return [AppNames(name: "Mail")] }
        r.model.setVisible(true)
        check(within { r.model.meLoaded }, "me.md is shown before the list of apps is there")
        r.model.editMe("I live in Lisbon.")
        let start = Date()
        check(r.model.saveBeforeQuit() == nil && r.text(r.files.me) == "I live in Lisbon.", "saved")
        check(Date().timeIntervalSince(start) < 2, "and Robin quits without waiting for the apps")
        apps.signal()
        check(within { r.model.installedApps?.map(\.name) == ["Mail"] }, "which come later")
        r.model.setVisible(false)
    }

    // W7
    static func aboutYouChangedOutside() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        func conflict(_ theirs: String, _ mine: String) {
            r.put(theirs, r.files.me)
            r.model.editMe(mine)
            check(within { r.model.meProblem == .changed } && r.text(r.files.me) == theirs && r.model.meText == mine, "neither text is lost")
        }
        r.put("One.", r.files.me)
        r.tell()
        r.model.setVisible(true)
        within { r.model.meLoaded }
        conflict("Two, from an editor.", "Mine.")
        check(within { r.text(r.files.draft)?.hasSuffix("\nMine.") ?? false }, "the draft is on the disk")

        // Robin starts again.
        r.model.windowClosed()
        r.model = SettingsModel(files: r.files)
        r.start()
        r.model.setVisible(true)
        check(within { r.model.meText == "Mine." } && r.model.meProblem == .changed && r.text(r.files.me) == "Two, from an editor.", "the question is still there")
        r.model.keepMine()
        check(within { r.model.notes[.me] == .saved } && r.text(r.files.me) == "Mine." && r.text(r.files.draft) == nil, "Keep mine")

        conflict("Three, from an editor.", "Mine again.")
        within { r.text(r.files.draft) != nil }
        r.model.useFile()
        check(within { r.model.meText == "Three, from an editor." } && r.model.meProblem == nil && r.text(r.files.draft) == nil, "Use the file")
        check(r.text(r.files.me) == "Three, from an editor.", "which stays as it was")

        // Nothing typed here: the new text is shown without a question.
        r.put("Four.", r.files.me)
        r.tell()
        check(within { r.model.meText == "Four." } && r.model.meProblem == nil, "an outside change follows")

        // Nobody may read it any more. robind goes on with the version from before.
        var s = r.state(), me = s["me"] as! [String: Any]
        me["file"] = ["state": "unreadable", "in_use": "older", "rev": SettingsFile.rev(Data("Four.".utf8))]
        s["me"] = me
        chmod(r.files.me.path, 0)
        r.model.receive(s)
        check(within { r.model.meProblem == .unreadable } && r.model.meText == "Four.", "the row says so before anything is typed")
        chmod(r.files.me.path, 0o600)
        r.tell()
        check(within { r.model.meProblem == nil }, "readable again")
        r.model.setVisible(false)
    }

    static func aboutYouThatCantBeRead() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("One.", r.files.me)
        r.tell()
        r.model.setVisible(true)
        within { r.model.meLoaded }
        for (press, name) in [({ $0.keepMine() }, "Keep mine"), ({ $0.useFile() }, "Use the file")] as [((SettingsModel) -> Void, String)] {
            r.put("From an editor.", r.files.me)
            r.model.editMe("Mine.")
            within { r.model.meProblem == .changed }
            chmod(r.files.me.path, 0)
            press(r.model)
            check(within { r.model.meProblem == .unreadable }, "\(name) says that Robin can't read the file")
            check(within { r.text(r.files.draft)?.hasSuffix("\nMine.") ?? false } && r.model.saveBeforeQuit() == nil, "and what was typed is on the disk")
            chmod(r.files.me.path, 0o600)
            r.tell()
            check(within { r.model.meProblem == .changed } && r.model.meText == "Mine.", "readable again, the question is back")
            r.model.useFile()
            check(within { r.model.meText == "From an editor." && r.model.meProblem == nil } && r.text(r.files.draft) == nil, "and can be answered")
            r.put("One.", r.files.me)
            r.tell()
            within { r.model.meText == "One." }
        }
        r.model.setVisible(false)
    }

    /// Robin quit just after a write, before it knew of it.
    static func aboutYouThatIsSavedAlready() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("One.", r.files.me)
        r.tell()
        r.model.times.meQuiet = 60
        r.model.setVisible(true)
        within { r.model.meLoaded }
        r.model.editMe("Two.")
        r.put("Two.", r.files.me)
        check(r.model.saveBeforeQuit() == nil && r.text(r.files.draft) == nil, "a text that is in the file leaves no draft")
        r.put("0000000000000000\nTwo.", r.files.draft)          // one that an older Robin left
        r.model = SettingsModel(files: r.files)
        r.start()
        r.model.setVisible(true)
        check(within { r.model.meLoaded && r.text(r.files.draft) == nil } && r.model.meText == "Two." && r.model.meProblem == nil && r.model.notes[.me] == nil, "nor a question at the next start")
        r.model.setVisible(false)
    }

    static func aQuitWritesWhatWaits() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.answer = .none
        r.model.times.answer = 1
        r.model.set(.speakAnswers, .bool(false))
        r.model.setQuiet(from: 1320, to: 420)
        within { r.sent.count { $0["type"] as? String == "settings_reload" } == 2 }
        r.model.set(.ambientHelp, .bool(true))
        r.model.ignore("Passwords")
        r.model.setQuiet(from: 1320, to: 360)
        within(0.05)
        check(r.settings()["ambient_help"] == nil && r.text(r.files.rules)?.contains("Passwords") == false, "they wait for robind's answer to the first ones")
        let folder = r.files.rules.deletingLastPathComponent().path
        chmod(folder, 0o500)
        check(r.model.saveBeforeQuit() == Question(title: "Quit without saving your last changes?", text: "Robin couldn’t save them in settings.json and rules.md.", button: "Quit"), "the user is asked when they can't be written")
        chmod(folder, 0o700)
        check(r.model.saveBeforeQuit() == nil, "nothing is lost")
        func good() -> Bool {
            let t = r.text(r.files.rules) ?? ""
            return r.settings()["ambient_help"] as? Bool == true && t.components(separatedBy: "Passwords").count == 2 && t.contains("22:00-06:00") && !t.contains("07:00")
        }
        check(good(), "a setting, an ignored app and the quiet hours are on the disk")
        // Quit was cancelled.
        r.answer = .right
        check(within { r.model.notes[.apps] == .saved && r.model.notes[.quiet] == .saved } && good(), "and are there once")
        check(r.model.quiet == .on(1320, 360) && r.model.ignoredApps == ["Passwords"], "the window shows them")
    }

    static func aFailedRuleIsNotForgotten() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.put("", r.files.rules)
        r.tell()
        let folder = r.files.rules.deletingLastPathComponent().path
        func add(_ action: String) { r.model.changeDraft { $0.action = action }; r.model.addRule() }
        let no = Note.failed("Not saved. Robin can’t write to rules.md.")
        chmod(folder, 0o500)
        add("send"); within { r.model.notes[.rules] == no }
        add("delete"); within { r.model.notes[.rules] == no && r.seen[.rules]?.count(where: { $0 == no }) == 2 }
        chmod(folder, 0o700)
        r.model.tryAgain(.rules)
        check(within { r.model.notes[.rules] == .saved } && r.model.rules(.never).map(\.text) == ["send", "delete"], "Try again writes both rules")
        chmod(folder, 0o500)
        add("type"); within { r.model.notes[.rules] == no }
        chmod(folder, 0o700)
        add("open")
        check(within { r.model.notes[.rules] == .saved } && r.model.rules(.never).map(\.text) == ["send", "delete", "type", "open"], "and so does the next rule")
        r.words = { _ in ["send"] }
        r.model.changeDraft { $0.action = ""; $0.other = "send <!-- this" }
        r.model.addRule()
        check(within { r.model.notes[.rules] == .failed("Not saved. rules.md can’t hold this line.", show: true) }, "a line that can never be saved offers the file, not another try")
    }

    static func aListThatIsCut() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.most = 2
        r.put("## Never\n- send\n- delete\n## Ignore apps\n- Mail\n", r.files.rules)
        r.tell()
        check(!r.model.isCut(.never), "all of it is listed")
        r.model.changeDraft { $0.action = "type" }
        r.model.addRule()
        check(within { r.model.notes[.rules] == .saved } && r.text(r.files.rules)?.contains("- type\n") == true, "a rule that no longer fits in the list is saved")
        check(r.model.isCut(.never) && !r.model.isCut(.askFirst) && !r.model.isCut(.ignoreApps), "and the window knows that rules.md has more")
    }

    static func damagedFilesAreShown() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        var shown: [String] = []
        r.model.reveal = { shown.append($0.lastPathComponent) }
        r.model.showHistory()
        for row in [RowID.activity, .claudeCode, .codexAlerts] { r.model.show(row) }
        check(shown == ["history", "memory.db", "settings.json", "config.toml"], "each row has the file that it can't read: \(shown)")
        let f = RobinFiles.standard(["HOME": "/Users/mira", "CODEX_HOME": "/tmp/c"], support: URL(fileURLWithPath: "/tmp/s"))
        check([f.history, f.activity, f.claude, f.codex].map(\.path) == ["/Users/mira/Robin/history", "/tmp/s/memory.db", "/Users/mira/.claude/settings.json", "/tmp/c/config.toml"], "where robind and robin-hook have them")
    }

    static func aLostConnection() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.answer = .none
        r.model.times.answer = 60
        r.model.set(.speakAnswers, .bool(false))
        within { r.sent.contains { $0["type"] as? String == "settings_reload" } }
        r.model.disconnected()
        check(r.model.live, "a short gap changes nothing")
        check(within(1) { r.model.notes[.speak] == .unconfirmed }, "a question to a robind that is gone gets no answer")
        check(within { r.model.offline } && !r.model.live && r.model.headline.line == "Reconnecting…", "after a while it says so")
        r.model.connected()
        r.model.disconnected()
        r.model.connected()
        within(0.3)
        check(r.model.live, "back before the time was over")
    }

    static func namesAreForgotten() throws {
        let r = try FakeRobind()
        defer { r.remove() }
        r.model.showNames()
        check(within { r.model.names?.list == ["Jonas Weber", "Priya Nair"] }, "the list")
        r.names = ["Priya Nair"]
        r.model.confirm(.forget("Jonas Weber"))
        check(within { r.model.names?.list == ["Priya Nair"] } && r.model.sheet == .names && r.sent.contains { $0["name"] as? String == "Jonas Weber" }, "forgotten, and the list is open")
        r.peopleDone = ["ok": false, "code": "not_found"]
        r.model.confirm(.forget("Jonas Weber"))
        within(0.2)
        check(r.model.namesProblem == nil, "a name that is gone already is forgotten")
        r.peopleDone = ["ok": false, "code": "io"]
        r.model.confirm(.clearNames(1))
        check(within { r.model.notes[.people] == .failed("Not cleared. Robin can’t write its files.") }, "not cleared")
        r.peopleDone = nil
        r.model.confirm(.eraseActivity(switches: 4, facts: 1, concepts: 2))
        check(within { r.model.notes[.activity] == .failed("Robin hasn’t confirmed it.") }, "no answer is not an erased list")
        r.peopleDone = ["ok": true]
        r.model.tryAgain(.activity)
        check(within { r.model.notes[.activity] == nil }, "Try again")
    }
}
