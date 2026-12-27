import AppKit
import Combine

// The settings window's model and the real link to robind against a real debug robind, on the made-up home of
// scripts/test-joint.sh. Each check changes something the way the window does and then looks at what robind does with it.
// The screen, the mouse and the AIs are played here and by joint_ai.py. No window opens.

/// Part of everything said, typed, read and named here. It may be in no log.
private let mark = "zebrafinch"

@main
@MainActor
struct Joint {
    static var passed = 0, failed = 0
    static func check(_ ok: Bool, _ what: String) {
        if ok { passed += 1 } else { failed += 1 }
        print("\(ok ? "  ok    " : "  FAILED") \(what)")
    }

    static func main() async {
        setvbuf(stdout, nil, _IOLBF, 0)
        let env = ProcessInfo.processInfo.environment
        guard let home = env["ROBIN_JOINT_HOME"], home.hasPrefix("/private/tmp/rj"), env["HOME"] == home, supportDir().path.hasSuffix("\(home.dropFirst(8))/Library/Application Support/Robin"),
              socketPath().hasPrefix(home) else { print("not on a made-up home"); exit(2) }
        let only = Set(CommandLine.arguments.dropFirst())
        let w = World(URL(fileURLWithPath: home, isDirectory: true))
        await w.start()
        for (id, run) in [("C2", w.controls), ("C3", w.brokenFiles), ("C4", w.killed), ("C5", w.signIns), ("C6", w.twoEditors)] as [(String, () async -> Void)]
        where only.isEmpty || only.contains(id) {
            print(id)
            await run()
        }
        w.daemon.shutdown()
        print("C7")
        w.logs()
        print("\(passed) passed, \(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }
}

@MainActor
private final class World {
    let home: URL, files: RobinFiles, daemon = Daemon(), model: SettingsModel
    var got: [[String: Any]] = []
    /// Every note of each row, in order.
    var notes: [RowID: [Note]] = [:]
    var connections = 0, connected = false
    private var watching: AnyCancellable?
    private var utterance = 0
    /// What the screen shows when robind asks.
    var app = AppNames(name: "Notes"), title = "", elements: [[String: Any]] = []

    init(_ home: URL) {
        self.home = home
        files = .standard()
        model = SettingsModel(files: files)
    }

    func check(_ ok: Bool, _ what: String) { Joint.check(ok, what) }
    func path(_ p: String) -> URL { home.appendingPathComponent(p) }
    func put(_ url: URL, _ text: String) {
        try! FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try! Data(text.utf8).write(to: url, options: .atomic)
    }
    func read(_ url: URL) -> String { (try? String(contentsOf: url, encoding: .utf8)) ?? "" }
    func gone(_ p: String) { try? FileManager.default.removeItem(at: path(p)) }
    func pause(_ s: Double) async { try? await Task.sleep(for: .seconds(s)) }
    @discardableResult
    func until(_ s: Double = 12, _ ok: () -> Bool) async -> Bool {
        let end = Date().addingTimeInterval(s)
        while !ok() { if Date() > end { return false }; await pause(0.02) }
        return true
    }

    /// The wiring of App.swift, without what shows or hears.
    func start() async {
        put(path(".codex/auth.json"), "account")
        put(path("claude-account"), "account")
        put(files.settings, "{\"theirs\": \"\(mark)\"}\n")
        put(files.rules, "# Mine\n\n## When\n- when I open Calendar, mute Slack\n")
        put(files.me, "I am \(mark).\n")
        model.readPermissions = { _ in Permissions(mic: .allowed, micName: "None") }
        model.send = { [daemon] m in daemon.send(m) }
        model.restartHelper = { [daemon] done in daemon.restartHelper { ok in MainActor.assumeIsolated { done(ok) } } }
        model.readAgents = { await AgentAlerts.status().map { AgentState(claude: $0.claude, codex: $0.codex, canInstall: $0.canInstall) } }
        model.setAgent = { await AgentAlerts.set($0, on: $1) }
        model.times.saved = 0.3
        watching = model.$notes.sink { [weak self] all in
            guard let self else { return }
            for (row, n) in all where notes[row]?.last != n { notes[row, default: []].append(n) }
        }
        daemon.onMessage = { [weak self] m in MainActor.assumeIsolated { self?.route(m) } }
        daemon.onConnect = { [weak self] in MainActor.assumeIsolated {
            self?.connections += 1
            self?.connected = true
            self?.model.connected()
            self?.front()
        } }
        daemon.onDisconnect = { [weak self] in MainActor.assumeIsolated {
            self?.connected = false
            self?.model.disconnected()
        } }
        daemon.onStuck = { [weak self] _ in MainActor.assumeIsolated { self?.model.helperStopped() } }
        daemon.start(spawn: true)
        guard await until(60, { model.state != nil }) else { return check(false, "robind starts and the model has its state") }
        model.setVisible(true)
        check(await until { model.state?.ai.codex.state == .ready && model.state?.ai.claude.state == .ready && model.meLoaded }, "the window has the state, both AIs and me.md")
        check(model.headline.code == 14, "the headline: Robin is listening")
    }

    // MARK: the app's other parts, played

    private func route(_ m: [String: Any]) {
        if model.receive(m) { return }
        got.append(m)
        if m["type"] as? String == "capture_screen", let id = m["id"] as? String {
            daemon.send(["type": "screen", "id": id, "image_b64": "QUJDRA==", "media_type": "image/jpeg", "width": 100, "height": 100, "scale": 1,
                         "display": ["x": 0, "y": 0, "w": 100, "h": 100], "pointer": ["x": 1, "y": 1], "front_app": app.name, "names": app.all,
                         "window_title": title, "snapshot": "s", "elements": elements, "t_captured": nowMs()])
        }
    }

    func front(_ a: AppNames? = nil) {
        if let a { app = a }
        daemon.send(["type": "front_app", "name": app.name, "names": app.all, "bundle_id": NSNull()])
    }
    func button(_ id: String, _ label: String) -> [String: Any] {
        ["id": id, "role": "AXButton", "label": label, "frame": ["x": 10, "y": 10, "w": 20, "h": 10], "enabled": true]
    }
    func input() { daemon.send(["type": "user_input", "kind": "pointer", "t": nowMs()]) }

    func say(_ text: String) {
        utterance += 1
        daemon.send(["type": "transcript", "utterance": utterance, "text": text, "final": true, "t_speech_end": nowMs() - 50, "t_heard": nowMs()])
    }
    /// The messages of robind from now on that match, waiting for the first.
    func next(_ s: Double = 12, _ of: ([String: Any]) -> Bool) async -> [String: Any]? {
        await until(s) { got.contains(where: of) }
        return got.first(where: of)
    }
    func type(_ m: [String: Any]) -> String { m["type"] as? String ?? "" }

    /// Asks about the window in front: the card's text, and whether it was said aloud and looked at.
    func ask() async -> (text: String, spoken: Bool, looked: Bool) {
        got = []
        say("Robin, what does this \(mark) window say?")
        let card = await next { type($0) == "card" }
        await pause(0.3)
        return (card?["text"] as? String ?? "", got.contains { type($0) == "speak" && ($0["id"] as? String ?? "").hasPrefix("an.") }, got.contains { type($0) == "capture_screen" })
    }
    /// Starts a task whose first step is `action`: "refused", "asks", "does it" or what else came.
    func task(_ action: String, in a: AppNames) async -> String {
        front(a)
        elements = [button("e1", "Send"), button("e2", "Bold")]
        put(path("reply"), "{\"action\": \(action)}")
        defer { gone("reply"); elements = [] }
        got = []
        say("Robin, press the \(mark) button")
        let m = await next { ["card", "choice_card", "act"].contains(type($0)) }
        let result = switch m.map(type) {
        case "card": (m?["text"] as? String ?? "").contains("Your rules say never") ? "refused" : "card: \(m?["text"] ?? "")"
        case "choice_card": "asks"
        case "act": "does it"
        default: "nothing"
        }
        say("Robin, stop")
        await pause(0.5)
        return result
    }

    /// What the AIs were asked since `from`.
    struct Asked: Decodable { var ai: String, text: String }
    func asked() -> [Asked] { read(path("asked")).split(separator: "\n").compactMap { try? JSONDecoder().decode(Asked.self, from: Data($0.utf8)) } }

    /// The row says "Saved", or what it says instead.
    func saved(_ row: RowID, _ change: () -> Void) async -> Bool {
        notes[row] = []
        change()
        await until { notes[row]?.last == .saved || { if case .failed = notes[row]?.last { true } else { notes[row]?.last == .unconfirmed } }() }
        return notes[row]?.last == .saved
    }
    func json() -> [String: Any] { (try? SettingsFile.read(files.settings).json) ?? [:] }

    // MARK: C2

    func controls() async {
        await pickAndLearn()
        await speech()
        await ambient()
        await summaries()
        await people()
        await rules()
        await ignored()
        await quietHours()
        await me()
        await alerts()
        await brain()
    }

    private func pickAndLearn() async {
        let v = "com.example.voice"
        check(await saved(.voice) { model.set(.voice, .text(v)) } && model.state?.settings.voice.value == v && json()["voice"] as? String == v,
              "voice: robind has the one that was picked")
        check(json()["theirs"] as? String == mark, "a key that is not Robin's stays")
    }

    private func speech() async {
        front(AppNames(name: "Notes"))
        check(await ask().spoken, "speak answers on: an answer is said")
        check(await saved(.speak) { model.set(.speakAnswers, .bool(false)) }, "speak answers off: saved")
        let a = await ask()
        check(!a.spoken && a.text.contains("answers"), "the answer comes as text only")
        say("Robin, speak up")
        _ = await saved(.speak) { model.set(.speakAnswers, .bool(true)) }
        check(await ask().spoken, "on again: said again")
    }

    private func ambient() async {
        let talk = { [self] (word: String) in say("we talked about the \(mark) \(word) and how many of them live near the river in the north of the country") }
        elements = [["id": "t", "role": "AXTextArea", "label": "\(mark) glance text here", "value": "\(mark) glance text of the window", "frame": ["x": 0, "y": 0, "w": 90, "h": 90], "enabled": true]]
        func glances() -> Int { got.count { type($0) == "capture_screen" && $0["ax_only"] as? Bool == true } }
        got = []
        input(); talk("offword"); input()
        await pause(7)
        check(glances() == 0 && !asked().contains { $0.text.contains("offword") }, "ambient help off: no look at the window, no talk to an AI")
        check(await saved(.ambient) { model.set(.ambientHelp, .bool(true)) }, "ambient help on: saved")
        input(); talk("onword")
        check(await until(15) { glances() > 0 }, "it looks at the window")
        check(await until(40) { asked().contains { $0.text.contains("onword") } }, "and the talk goes to an AI")
        check(await saved(.ambient) { model.set(.ambientHelp, .bool(false)) }, "off again: saved")
        got = []
        input(); talk("laterword")
        await pause(35)
        check(glances() == 0 && !asked().contains { $0.text.contains("laterword") }, "nothing is looked at or asked any more")
        elements = []
    }

    private func summaries() async {
        func banners(_ word: String) { for i in 0..<5 { daemon.send(["type": "notification", "app": "Slack", "names": ["Slack"], "title": "\(mark) \(word)", "body": "\(i)", "t": nowMs()]) } }
        input(); banners("offbanner")
        await pause(3)
        got = []
        say("Robin, what did I miss?")
        let none = await next { type($0) == "card" }
        check(none?["text"] as? String == "Notification summaries are off, so I can\u{2019}t tell. Turn them on in Settings, Privacy.", "summaries off: Robin says that it can't tell")
        check(await saved(.summaries) { model.set(.notificationSummaries, .bool(true)) }, "summaries on: saved")
        input(); banners("onbanner")
        check(await until(20) { asked().contains { $0.text.contains("onbanner") } }, "five banners go to an AI")
        check(!asked().contains { $0.text.contains("offbanner") }, "and none that came while they were off")
        check(await saved(.summaries) { model.set(.notificationSummaries, .bool(false)) }, "off again: saved")
        _ = await saved(.summaries) { model.set(.notificationSummaries, .bool(true)) }
        got = []
        say("Robin, what did I miss?")
        check(await next { type($0) == "card" }?["text"] as? String == "No notifications since you turned summaries on. I can\u{2019}t tell what came before.", "the ones it had are gone")
        _ = await saved(.summaries) { model.set(.notificationSummaries, .bool(false)) }
    }

    private func people() async {
        func see(_ name: String) async { title = "\(name) (DM) - Acme - Slack"; _ = await ask() }
        front(AppNames(name: "Slack"))
        await see("Dana \(mark)")
        check(await until { model.state?.people.count == 1 }, "remember people on: a name on screen is kept")
        check(await saved(.people) { model.set(.rememberPeople, .bool(false)) }, "off: saved")
        await see("Mira \(mark)")
        _ = await model.reloaded()
        let kept = read(path("Robin/history/interactions.jsonl"))
        check(model.state?.people.count == 1 && kept.contains("Dana") && !kept.contains("Mira"), "a new name is not kept, the old one stays")
        model.showNames()
        check(await until { model.names != nil } && model.names?.list == ["Dana \(mark)"], "Show lists it while off")
        model.sheet = nil
        model.confirm(.clearNames(1))
        check(await until { model.state?.people.count == 0 } && !read(path("Robin/history/interactions.jsonl")).contains("Dana"), "Clear empties the file while off")
        _ = await saved(.people) { model.set(.rememberPeople, .bool(true)) }
        await see("Jonas \(mark)")
        check(await until { model.state?.people.count == 1 }, "on again: a name is kept")
        title = ""
    }

    private func rules() async {
        let press = "{\"kind\": \"press\", \"el\": \"e1\"}", bold = "{\"kind\": \"press\", \"el\": \"e2\"}"
        let mail = AppNames(name: "Mail"), messages = AppNames(name: "Messages"), notes = AppNames(name: "Notes")
        check(await task(press, in: mail) == "asks", "before the rule: Send in Mail waits for the OK")
        model.changeDraft { $0.never = true; $0.action = "send"; $0.app = "Mail" }
        check(await saved(.rules) { model.addRule() }, "never send in Mail: saved")
        check(await task(press, in: mail) == "refused", "Send in Mail is refused")
        check(await task(press, in: messages) == "asks", "Send in Messages goes on as before")

        check(await task(bold, in: notes) == "does it", "before the rule: Bold in Notes is pressed")
        model.changeDraft { $0.never = false; $0.action = ""; $0.other = "press bold"; $0.app = "" }
        check(await until { model.draft.words?.isEmpty == false }, "robind names the words that count")
        check(await saved(.rules) { model.addRule() }, "ask first about other words: saved")
        check(await task(bold, in: notes) == "asks", "Bold waits for the OK now")
        if let r = model.state?.rules.never.first { check(await saved(.rules) { model.removeRule(r, .never) }, "the rule for Mail goes") }
        check(await task(press, in: mail) == "asks", "Send in Mail waits for the OK again")
        check(read(files.rules).hasPrefix("# Mine\n\n## When\n- when I open Calendar, mute Slack\n"), "what the user wrote in rules.md is as it was")
    }

    private func ignored() async {
        // The name on disk, as the app menu of the window adds it. It runs as "iTerm2".
        let term = AppNames(name: "iTerm2", file: "iTerm")
        front(term)
        check(await ask().looked, "before: a question gets a look at the app")
        check(await saved(.apps) { model.ignore("iTerm") }, "ignored under the name of its file: saved")
        var a = await ask()
        check(!a.looked && a.text.contains("ignore list"), "it is not looked at, while it is in front already")
        front(AppNames(name: "Notes"))
        a = await ask()
        check(a.looked, "another app is")
        got = []
        _ = await saved(.apps) { model.stopIgnoring("iTerm") }
        front(term)
        check(await ask().looked, "off the list: looked at again")
        // Written in an editor, with the window closed.
        model.setVisible(false)
        put(files.rules, read(files.rules) + "\n## Ignore apps\n- iterm\n")
        await pause(3)
        check(await !ask().looked, "the same with the window closed and the line written in an editor")
        model.setVisible(true)
        await until { model.ignoredApps == ["iterm"] }
        check(await saved(.apps) { model.stopIgnoring("iterm") }, "the window takes that line out")
        front(AppNames(name: "Notes"))
    }

    private func quietHours() async {
        check(await saved(.quiet) { model.setQuiet(from: (model.minuteOfDay + 1380) % 1440, to: (model.minuteOfDay + 60) % 1440) }, "quiet hours around now: saved")
        check(await until { model.headline.code == 13 }, "the headline says so")
        got = []
        front(AppNames(name: "Calendar"))
        await pause(4)
        check(!got.contains { type($0) == "choice_card" }, "the card of a rule of the user's stays away")
        check(await !ask().text.isEmpty, "a question is answered all the same")
        got = []
        check(await saved(.quiet) { model.setQuiet(on: false) } && model.headline.code == 14, "off: saved")
        check(await next(45) { type($0) == "choice_card" } != nil, "the card comes now")
        front(AppNames(name: "Notes"))
        say("Robin, stop")
        await pause(1)
    }

    private func me() async {
        check(model.meText == "I am \(mark).\n", "the window shows me.md")
        check(await saved(.me) { model.editMe("I am \(mark) and I like \(mark)tea.\n") }, "typed text: saved")
        _ = await ask()
        check(asked().last?.text.contains("\(mark)tea") == true, "the next question has it")
    }

    private func alerts() async {
        let f = path(".claude/settings.json")
        put(f, "{\"theirs\": true}\n")
        model.refreshSlow()
        check(await until { model.agents?.canInstall == true && model.alerts(.claudeCode) == "off" }, "alerts of Claude Code: off")
        model.setAlerts(.claudeCode, true)
        check(await until { model.alerts(.claudeCode) == "on" } && read(f).contains("robin-hook") && read(f).contains("theirs"), "on: its file has the hook and keeps the rest")
        model.setAlerts(.claudeCode, false)
        check(await until { model.alerts(.claudeCode) == "off" } && !read(f).contains("robin-hook"), "off: the hook is out")
    }

    private func brain() async {
        check(await ask().text.hasPrefix("codex"), "Codex is picked and answers")
        model.pick(.claude)
        check(await until(30) { model.switching == nil && model.state?.settings.brain.value == "claude" }, "Claude picked")
        check(model.state?.answering == .claude && model.headline.code == 14, "the window names Claude")
        check(await ask().text.hasPrefix("claude"), "Claude answers")
        say("Robin, start a diagram")
        check(await until { model.state?.busy?.contains("drawing") == true }, "robind says that a drawing is on")
        let connection = connections
        model.pick(.codex)
        check(model.sheet == nil, "a live switch asks for no confirmation")
        check(await until(30) {
            model.switching == nil && model.notes[.brain] == .saved && model.state?.answering == .codex
        } && json()["brain"] as? String == "codex", "Codex is saved and selected for the next answer")
        check(connected && connections == connection && !model.waitsForRestart, "the helper stays connected without a restart")
        check(model.state?.busy?.contains("drawing") == true, "the drawing stays active after the switch")

        say("Robin, stop drawing")
        let idle = await until {
            model.state?.busy?.contains("drawing") == false && model.state?.work.busy == false
        }
        check(idle, "the stop command returns Robin to idle")
        guard idle else { return }
        check(await ask().text.hasPrefix("codex"), "the next question is answered by Codex")
    }

    // MARK: C3

    private enum Break: String, CaseIterable { case noPermission = "no permission", badText = "bad text", deleted, linkToNothing = "a link to nothing" }

    func brokenFiles() async {
        _ = await saved(.apps) { model.ignore("Zoom") }
        _ = await saved(.speak) { model.set(.speakAnswers, .bool(false)) }
        put(files.mcp, "{\"mcpServers\": {}}\n")
        for (name, url) in [("settings.json", files.settings), ("rules.md", files.rules), ("me.md", files.me), ("mcp.json", files.mcp)] {
            for b in Break.allCases {
                for restart in [false, true] { await broken(name, url, b, restart: restart) }
            }
        }
        _ = await saved(.speak) { model.set(.speakAnswers, .bool(true)) }
        _ = await saved(.apps) { model.stopIgnoring("Zoom") }
    }

    private func broken(_ name: String, _ url: URL, _ b: Break, restart: Bool) async {
        let fm = FileManager.default, what = "\(name), \(b.rawValue), \(restart ? "before robind starts" : "while it runs")"
        await until { model.live && model.headline.code == 14 && model.meProblem == nil }
        let before = try! Data(contentsOf: url)
        var there: Data? = before
        switch b {
        case .noPermission: chmod(url.path, 0)
        case .badText: there = Data([0xff, 0xfe, 0x7b]); try! there!.write(to: url, options: .atomic)
        case .deleted: there = nil; try! fm.removeItem(at: url)
        case .linkToNothing: try! fm.removeItem(at: url); try! fm.createSymbolicLink(atPath: url.path, withDestinationPath: path("nowhere").path)
        }
        if restart {
            var ok: Bool?
            daemon.restartHelper { r in MainActor.assumeIsolated { ok = r } }
            await until(20) { ok != nil }
        }
        let bad = b != .deleted
        func file() -> String {
            guard let s = model.state else { return "" }
            return switch name { case "settings.json": s.settingsFile.state; case "rules.md": s.rules.file.state; case "me.md": s.me.file.state; default: s.connectors.state }
        }
        let known = await until { model.live && (bad ? !["ok", "missing", "off", "none"].contains(file()) : file() != "ok") }
        await until { model.headline.code != 1 }
        let h = model.headline
        let right = switch name {
        case "rules.md" where bad: h.code == (restart ? 3 : 4)
        case "settings.json" where bad: h.code == 11 && h.line == (restart ? "Every setting is at its default, and no names are saved." : "Your last settings still apply.")
        case "me.md" where bad: await until { model.meProblem == .unreadable } && h.code == 14
        default: h.code == 14
        }
        check(known && right, "\(what): \(file()), \(h.title). \(h.line)")

        // robind does what that line says.
        if name == "rules.md" {
            front(AppNames(name: "Zoom"))
            let looks = await ask().looked
            check(looks == (restart || !bad), "\(what): the ignored app is \(looks ? "read" : "left alone")")
            front(AppNames(name: "Notes"))
        }
        if name == "settings.json" {
            let spoken = await ask().spoken
            check(spoken == (restart || !bad), "\(what): an answer is \(spoken ? "said" : "not said")")
        }
        // A change made now is refused, or it goes into a new file.
        if bad {
            switch name {
            case "settings.json": check(await !saved(.summaries) { model.set(.notificationSummaries, .bool(true)) } && !model.isOn(.notificationSummaries), "\(what): a change is not saved and says so")
            case "rules.md":
                check(await !saved(.apps) { model.ignore("Mail") } && !model.ignoredApps.contains("Mail"), "\(what): a change is not saved and says so")
            case "me.md": model.editMe("other text")
            default: break
            }
            await pause(name == "me.md" ? 1.3 : 0)
            chmod(url.path, 0o600)
            if b == .linkToNothing {
                check((try? fm.destinationOfSymbolicLink(atPath: url.path)) == path("nowhere").path && !fm.fileExists(atPath: path("nowhere").path), "\(what): the link is as it was")
            } else {
                check((try? Data(contentsOf: url)) == there, "\(what): the file is as it was")
            }
        } else {
            check(!fm.fileExists(atPath: url.path), "\(what): no file comes back by itself")
        }
        try? fm.removeItem(at: url)
        try! before.write(to: url)
        chmod(url.path, 0o600)
        check(await until(15) { ["ok", "on", ""].contains(file()) || !bad && file() != "missing" } , "\(what): repaired, it counts again (\(file()))")
        await until(15) { model.headline.code == 14 }
        check(model.headline.code == 14, "\(what): the headline is back (\(model.headline.title))")
    }

    // MARK: C4

    /// The robind that this test's own Daemon started.
    private func pid() -> pid_t {
        let p = pid_t(read(supportDir().appendingPathComponent("robind.lock")).trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        var buf = [UInt8](repeating: 0, count: 4096)
        let n = p > 0 ? buf.withUnsafeMutableBytes { proc_pidpath(p, $0.baseAddress, UInt32($0.count)) } : 0
        guard n > 0, String(decoding: buf[..<Int(n)], as: UTF8.self).contains(home.lastPathComponent + "/Applications/Robin.app") else { return 0 }
        return p
    }
    /// robind stops answering, `change` is made and is on the disk, then robind is killed. What the row said until then.
    private func kill(during row: RowID, _ change: () -> Void, _ written: () -> Bool) async -> [Note] {
        await pause(10.5)  // An older one that ends is started again at once.
        let p = pid(), n = connections
        guard p > 0 else { check(false, "robind's process"); return [] }
        Darwin.kill(p, SIGSTOP)
        notes[row] = []
        change()
        check(await until { written() }, "the change is made while robind hangs")
        await pause(0.5)
        Darwin.kill(p, SIGKILL)
        await until { connections == n && !model.live || connections > n || notes[row]?.contains(.unconfirmed) == true }
        let said = notes[row] ?? []
        // The killed one can still take a connection for a moment: only one with the new process counts.
        check(await until(30) { connected && model.live && ![0, p].contains(pid()) }, "robind is back and the window works")
        return said
    }

    func killed() async {
        let was = model.isOn(.speakAnswers)
        var said = await kill(during: .speak, { model.set(.speakAnswers, .bool(!was)) }, { json()["speak_answers"] as? Bool == !was })
        check(!said.contains(.saved), "killed during a save of a switch: it never said Saved (\(said.map(word)))")
        check(await until { model.state?.settings.speakAnswers.value == !was && model.isOn(.speakAnswers) == !was && model.notes[.speak] == nil }, "the new robind has the change and the row is quiet")
        check(await ask().spoken == !was, "and does it")
        _ = await saved(.speak) { model.set(.speakAnswers, .bool(was)) }

        said = await kill(during: .apps, { model.ignore("Zoom") }, { read(files.rules).contains("- Zoom") })
        check(!said.contains(.saved), "killed during a save of a rule: it never said Saved (\(said.map(word)))")
        check(await until { model.state?.rules.ignoreApps.contains("Zoom") == true && model.ignoredApps.filter { $0 == "Zoom" }.count == 1 && model.notes[.apps] == nil }, "the app is on the list once")
        _ = await saved(.apps) { model.stopIgnoring("Zoom") }

        let text = "I am \(mark), killed.\n"
        said = await kill(during: .me, { model.editMe(text) }, { read(files.me) == text })
        check(!said.contains(.saved) && model.meText == text && read(files.me) == text, "killed during a save of me.md: the text is in the window and the file (\(said.map(word)))")
        check(await until { model.notes[.me] == nil && model.meProblem == nil }, "its row is quiet")

        // A name to clear. The controls may have left others.
        let others = model.state?.people.count ?? 0
        title = "Dana \(mark) (DM) - Acme - Slack"
        front(AppNames(name: "Slack"))
        _ = await ask()
        title = ""
        front(AppNames(name: "Notes"))
        await until { (model.state?.people.count ?? 0) > others }
        // It is written with the next names or at the end, and this end comes without one.
        await until(70) { read(path("Robin/history/interactions.jsonl")).contains("Dana \(mark)") }
        let count = model.state?.people.count ?? 0
        said = await kill(during: .people, { model.confirm(.clearNames(count)) }, { true })
        check(count > others && !said.contains(.saved), "killed during a clear: it never said it worked (\(said.map(word)))")
        check(model.notes[.people] == .failed(SettingsModel.noAnswer), "the row says that robind did not confirm it")
        check(model.state?.people.count == count, "the names are still counted (\(model.state?.people.count ?? -1) of \(count))")
        model.tryAgain(.people)
        check(await until { model.state?.people.count == 0 && model.notes[.people] == nil }, "Try again clears them (\(model.state?.people.count ?? -1) left, \(notes[.people]?.map(word) ?? []))")

        said = await kill(during: .brain, { model.pick(.claude) }, { json()["brain"] as? String == "claude" })
        check(!said.contains(.saved), "killed during a switch of the AI: it never said Saved (\(said.map(word)))")
        check(await until(20) { model.switching == nil && model.picked == .claude && model.state?.answering == .claude && model.brainFault == nil && model.headline.code == 14 }, "the window names Claude, with no fault")
        check(await ask().text.hasPrefix("claude"), "and Claude answers")
        model.pick(.codex)
        await until(30) { model.switching == nil && model.state?.answering == .codex }

        await pause(10.5)
        gone("claude-account"); gone("browser")
        model.setVisible(false)
        await pause(0.2)
        model.setVisible(true)
        await until { model.state?.ai.claude.state == .signedOut }
        model.signIn(.claude)
        check(await until { model.headline.code == 9 && !read(path("browser")).isEmpty }, "a sign-in runs")
        let n = connections
        Darwin.kill(pid(), SIGKILL)
        check(await until(30) { connections > n && model.live && model.headline.code == 14 && model.state?.ai.claude.state == .signedOut }, "killed during a sign-in: the window says signed out and offers it again (\(model.headline.title))")
        let login = pid_t(read(path("browser")).split(separator: "\n").last ?? "") ?? 0
        check(await until(5) { login > 0 && Darwin.kill(login, 0) != 0 }, "the old sign-in program is gone")
        put(path("finish"), "")
        model.signIn(.claude)
        check(await until { model.state?.ai.claude.state == .ready }, "the next sign-in works")
        gone("finish")
    }
    private func word(_ n: Note) -> String {
        switch n { case .saving(let slow): slow ? "saving, slow" : "saving"; case .saved: "SAVED"; case .failed(let t, _): t; case .unconfirmed: "unconfirmed" }
    }

    // MARK: C5

    func signIns() async {
        gone(".codex/auth.json"); gone("claude-account"); gone("browser"); gone("finish")
        var ok: Bool?
        daemon.restartHelper { r in MainActor.assumeIsolated { ok = r } }
        await until(20) { ok != nil }
        check(await until { model.state?.ai.codex.state == .signedOut && model.state?.ai.claude.state == .signedOut }, "signed out of both")
        check(model.headline.code == 10 && model.headline.button?.act == .signIn(.codex), "\(model.headline.title). \(model.headline.line)")
        check(await !ask().text.contains("answers."), "no AI answers a question")

        model.perform(.signIn(.codex))
        check(await until { model.headline.code == 9 && read(path("browser")).split(separator: "\n").count == 1 }, "sign in to Codex: \(model.headline.title)")
        model.perform(.cancelSignIn)
        check(await until { model.headline.code == 10 && model.state?.ai.codex.state == .signedOut }, "cancelled: \(model.headline.title)")
        model.perform(.signIn(.codex))
        await until { model.headline.code == 9 && read(path("browser")).split(separator: "\n").count == 2 }
        put(path("fail"), "")
        check(await until { model.headline.code == 10 && model.state?.ai.codex.state == .signedOut }, "the program ends without an account: \(model.headline.title)")
        gone("fail")
        model.perform(.signIn(.codex))
        await until { read(path("browser")).split(separator: "\n").count == 3 }
        put(path("finish"), "")
        check(await until { model.headline.code == 14 && model.state?.answering == .codex }, "signed in: \(model.headline.title), Codex answers")
        gone("finish")
        check(await ask().text.hasPrefix("codex"), "and the next question is answered by Codex")

        model.signIn(.claude)
        await until { read(path("browser")).split(separator: "\n").count == 4 }
        put(path("finish"), "")
        check(await until { model.state?.ai.claude.state == .ready }, "signed in to Claude too")
        gone("finish")
        gone(".codex/auth.json")
        ok = nil
        daemon.restartHelper { r in MainActor.assumeIsolated { ok = r } }
        await until(20) { ok != nil }
        check(await until { model.headline.code == 12 && model.state?.answering == .claude }, "Codex signed out elsewhere: \(model.headline.line)")
        check(await ask().text.hasPrefix("claude"), "and the next question is answered by Claude")
        put(path(".codex/auth.json"), "account")
        ok = nil
        daemon.restartHelper { r in MainActor.assumeIsolated { ok = r } }
        await until(20) { ok != nil }
        await until { model.headline.code == 14 }
    }

    // MARK: C6

    func twoEditors() async {
        let old = read(files.rules)
        for i in 0..<20 {
            model.changeDraft { $0.never = true; $0.action = ""; $0.other = "press window\(i)"; $0.app = "" }
            await until { model.draft.usable }
            // The editor saves, and the window at once after it, before robind has read the file.
            put(files.rules, read(files.rules) + "\n## Never\n- press editor\(i)\n")
            model.addRule()
            if i % 2 == 0 { model.ignore("Window App \(i)") }
            await until { let t = read(files.rules); return t.contains("press window\(i)\n") && (i % 2 == 1 || t.contains("Window App \(i)\n")) }
        }
        check(await until(20) { let s = model.state; return (0..<20).allSatisfy { i in s?.rules.never.contains { $0.text == "press editor\(i)" } == true && s?.rules.never.contains { $0.text == "press window\(i)" } == true } },
              "20 lines of an editor and 20 of the window: robind has them all")
        let now = read(files.rules)
        // The window adds to the sections that are there, so the old lines need not stay side by side.
        var rest = now.split(separator: "\n")[...]
        let kept = old.split(separator: "\n").allSatisfy { line in rest.firstIndex(of: line).map { rest = rest[($0 + 1)...]; return true } ?? false }
        check(kept, "and what was there before, in its order")
        check(await until { model.notes[.rules] == nil && model.notes[.apps] == nil }, "every row is quiet")

        // me.md: the window never writes over a version it did not show.
        model.editMe("The window \(mark).\n")
        put(files.me, "The editor \(mark).\n")
        check(await until { model.meProblem == .changed }, "me.md changed on both sides: the window asks")
        check(read(files.me) == "The editor \(mark).\n" && model.meText == "The window \(mark).\n", "both texts are there")
        model.keepMine()
        check(await until { read(files.me) == "The window \(mark).\n" && model.meProblem == nil }, "Keep mine writes the window's")
    }

    // MARK: C7

    func logs() {
        let log = read(path("log")).lowercased(), audit = read(supportDir().appendingPathComponent("audit.jsonl")).lowercased()
        check(log.contains("[robin] connected") && log.contains("robind: ") && !audit.isEmpty, "the log of the app and robind and the audit file are written")
        for (what, text) in [("log", log), ("audit file", audit)] {
            for word in [mark, "dana", "mira", "jonas", "iterm", "zoom", "acme", "editor1", "window1", "window app", "com.example.voice", home.lastPathComponent.lowercased() + "/robin/"] {
                check(!text.contains(word), "the \(what) has no \"\(word.replacingOccurrences(of: home.lastPathComponent.lowercased(), with: "…"))\"")
            }
        }
    }
}

private extension SettingsModel {
    /// robind has read the files again and what it said since is in use.
    func reloaded() async -> Bool {
        let before = notes[.speak]
        checkAgain(.speak)
        try? await Task.sleep(for: .seconds(1))
        return before == nil
    }
}
