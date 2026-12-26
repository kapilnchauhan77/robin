import AppKit

// Tests of what the Status tab sets up besides the providers: the path of the Claude and Codex programs, and "Your dot".
// robind is `Rig`: it answers a reload as the real one reads settings.json (a path it refuses, an email channel without
// both addresses, an older robind that sends none of these keys). ChatGPT, Mail and every link are fakes: no program runs,
// no link opens, no mail is read or sent, no window opens and no real home or network is used.

private let secretPath = "/zqpath/claude"
private let secretDot = "zqdot@example.com"
private let secretMe = "zqme@example.com"

@MainActor
private final class Rig {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-status-\(UUID().uuidString)", isDirectory: true)
    let files: RobinFiles
    let model: SettingsModel
    var setup: StatusSetup { model.statusSetup }
    var sent: [[String: Any]] = []
    /// The programs that robind accepts (`safe_program`). Any other path is refused.
    var good: Set<String> = []
    /// A robind that does not send the keys of this tab.
    var old = false
    var ignoresMail = false
    /// What the fake Mail answers to `mail.accounts`, and how often it was asked.
    var accountsReply: (ok: Bool, error: String?, data: Any?) = (true, nil, ["accounts": [secretMe, "zqother@example.com"]])
    var accountAsks = 0
    /// What the fake ChatGPT does with the link, and the links it was given.
    var tryReply: DotLink.Problem?
    var links: [(ref: String, text: String)] = []
    var holdTry: CheckedContinuation<DotLink.Problem?, Never>?
    var holding = false
    let today = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 24, hour: 12))!

    init(file: [String: Any]? = nil) throws {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        files = RobinFiles.standard(["HOME": dir.path], support: dir.appendingPathComponent("support", isDirectory: true))
        try FileManager.default.createDirectory(at: files.settings.deletingLastPathComponent(), withIntermediateDirectories: true)
        if let file { try JSONSerialization.data(withJSONObject: file).write(to: files.settings) }
        model = SettingsModel(files: files)
        model.times = .init(slow: 0.05, saved: 0.2, answer: 0.3, restart: 0.6, lost: 0.1, wordCheck: 0.02, meQuiet: 0.05, signIn: 1, provider: 0.4)
        model.send = { [weak self] m in self?.sent.append(m); self?.got(m) }
        model.tryDot = { [weak self] ref, text in
            guard let self else { return .refused }
            links.append((ref, text))
            if holding { return await withCheckedContinuation { holdTry = $0 } }
            return tryReply
        }
        model.mailAccounts = { [weak self] done in
            guard let self else { return }
            accountAsks += 1
            done(accountsReply.ok, accountsReply.error, accountsReply.data)
        }
        setup.environment = { [:] }
        setup.now = { [today] in today }
        tell()
    }
    func remove() { try? FileManager.default.removeItem(at: dir) }

    var file: [String: Any] { (try? JSONSerialization.jsonObject(with: Data(contentsOf: files.settings))) as? [String: Any] ?? [:] }
    var bytes: Data? { try? Data(contentsOf: files.settings) }
    func types(_ t: String) -> [[String: Any]] { sent.filter { $0["type"] as? String == t } }

    /// The state as robind would read the file: what it accepts and what it refuses, key by key.
    func state(reply: Int? = nil) -> [String: Any] {
        var s = Tests.healthy(), v = s["settings"] as! [String: Any]
        let f = file
        func val(_ k: String, _ ok: (Any) -> Bool = { _ in true }) -> [String: Any] {
            guard let raw = f[k] else { return ["value": NSNull(), "source": "default", "problem": NSNull()] }
            if raw is NSNull { return ["value": NSNull(), "source": "file", "problem": NSNull()] }
            return ok(raw) ? ["value": raw, "source": "file", "problem": NSNull()] : ["value": NSNull(), "source": "default", "problem": "value"]
        }
        if old {
            for k in ["claude_path", "codex_path", "dot_channel", "dot_address", "dot_from", "dot_confirmed"] { v[k] = nil }
        } else {
            for k in ["claude_path", "codex_path"] { v[k] = val(k) { ($0 as? String).map(good.contains) ?? false } }
            let mail: (Any) -> Bool = { ($0 as? String).map(StatusRules.mailAddress) ?? false }
            v["dot_address"] = val("dot_address", mail)
            v["dot_from"] = val("dot_from", mail)
            let addressed = (f["dot_address"] as? String).map(StatusRules.mailAddress) == true && (f["dot_from"] as? String).map(StatusRules.mailAddress) == true
            if let c = f["dot_channel"] as? String, ["link", "off"].contains(c) || c == "email" && addressed {
                v["dot_channel"] = ["value": c, "source": "file", "problem": NSNull()]
            } else {
                v["dot_channel"] = ["value": "link", "source": "default", "problem": (f["dot_channel"] == nil ? NSNull() as Any : "value")]
            }
            v["dot_confirmed"] = val("dot_confirmed") { ($0 as? String).flatMap { StatusRules.shown(day: $0, now: today) } != nil }
        }
        s["settings"] = v
        s["settings_file"] = bytes.map { ["state": "ok", "in_use": "file", "rev": SettingsFile.rev($0)] } ?? ["state": "missing", "in_use": "none", "rev": ""]
        if ignoresMail { var r = s["rules"] as! [String: Any]; r["ignore_apps"] = ["Mail"]; s["rules"] = r }
        s["reply_to"] = reply ?? NSNull()
        return s
    }
    func tell(reply: Int? = nil) { model.receive(state(reply: reply)) }

    private func got(_ m: [String: Any]) {
        if m["type"] as? String == "settings_reload" { tell(reply: m["id"] as? Int) }
    }

    func pause() {
        // Not the same thing as a lost connection: the window knows that robind is gone.
        model.disconnected()
    }

    /// Waits for a program row to say how its last action went.
    func settled(_ a: AIName) -> Bool {
        Tests.within(3) { if let n = setup.programNote[a], n != .busy { true } else { false } }
    }
    func settledDot() -> Bool { Tests.within(3) { setup.saveNote != .busy } }
}

extension Tests {
    static func statusSetupTests() {
        logHasNone(of: [secretPath, secretDot, secretMe, "zqpath", "zqother"], but: [], statusSetupParts)
    }

    private static func statusSetupParts() {
        pathsAndAddressesAreChecked()
        daysAreShownAsTheUserSaidThem()
        do {
            try aPathIsSavedAndNothingElseChanges()
            try aPathThatRobindRefusesIsNotKept()
            try aPathIsClearedOrNotAPath()
            try anEnvironmentVariableAnOldRobindAndNoRobindChangeNothing()
            try theDotIsChosenAndItsConfirmationIsOnlyTheUsers()
            try tryItOpensTheFixedHelloOnceAndOnlyAClickConfirms()
            try anAnswerOfAnotherMomentConfirmsNothing()
            try ignoredMailIsNeverQueried()
            try emailIsSavedAsAWholeOrNotAtAll()
            try aNewDestinationClearsTheConfirmation()
            try theTestEmailIsAskedForByAClickOnly()
        } catch { check(false, "the status setup tests could not run: \(error)") }
    }

    // MARK: pure rules

    private static func pathsAndAddressesAreChecked() {
        check(StatusRules.pathProblem("/usr/local/bin/claude") == nil && StatusRules.pathProblem("/a") == nil, "a full path")
        check(["claude", "~/bin/claude", "./claude", "", " /a"].allSatisfy { StatusRules.pathProblem($0) == .notAbsolute }, "not a full path")
        check(StatusRules.pathProblem("/a\nb") == .badCharacter && StatusRules.pathProblem("/a\u{0}b") == .badCharacter && StatusRules.pathProblem("/a\u{85}b") == .badCharacter, "no line break or control character")
        check(StatusRules.pathProblem("/" + String(repeating: "a", count: 1023)) == nil && StatusRules.pathProblem("/" + String(repeating: "a", count: 1024)) == .tooLong, "the edge of the length")
        // The same addresses as robind's own test of `dot_address` and `dot_from` (crates/robind/src/settings.rs).
        for ok in ["dot@example.com", "dana@example.com", "a@b.co"] { check(StatusRules.mailAddress(ok), "\(ok) is an address") }
        for bad in ["dot", "Dana <dot@example.com>", "a@example.com, b@example.com", "a@b@example.com", "a@example", "a@example..com", "a b@example.com", "@example.com", "a@.com", "a@example.", "a:b@example.com", "é@example.com", "a@exämple.com", "a(b)@example.com", ""] {
            check(!StatusRules.mailAddress(bad), "\(bad) is not an address")
        }
        check(StatusRules.mailAddress("a@" + String(repeating: "b", count: 244) + ".co") && !StatusRules.mailAddress("a@" + String(repeating: "b", count: 252) + ".co"), "the edge of 254")
    }

    private static func daysAreShownAsTheUserSaidThem() {
        let now = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 26, hour: 9))!
        check(StatusRules.shown(day: "2026-12-24", now: now) == "24 Dec" && StatusRules.shown(day: "2025-02-03", now: now) == "3 Feb 2025", "a day, with the year when it is not this one")
        check(["2026-02-29", "2026-13-01", "2026-04-31", "2026-1-01", "yesterday", "", "2026-12-22T10:00"].allSatisfy { StatusRules.shown(day: $0, now: now) == nil }, "what is not a day")
        check(StatusRules.shown(day: "2028-02-29", now: now) == "29 Feb 2028", "a leap day")
        check(StatusRules.day(Calendar.current.date(from: DateComponents(year: 2026, month: 1, day: 5, hour: 23, minute: 59))!) == "2026-01-05", "the local day, with its zeros")
    }

    // MARK: programs

    /// A program that would write a marker when it ran: no test here may run it.
    private static func marker(_ r: Rig) throws -> (path: String, marker: URL) {
        let bin = r.dir.appendingPathComponent("bin", isDirectory: true)
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        let m = r.dir.appendingPathComponent("ran")
        let p = bin.appendingPathComponent("claude")
        try "#!/bin/sh\ntouch '\(m.path)'\n".write(to: p, atomically: true, encoding: .utf8)
        chmod(p.path, 0o755)
        return (p.path, m)
    }

    private static func aPathIsSavedAndNothingElseChanges() throws {
        let r = try Rig(file: ["brain": "claude", "future_key": ["x": 1], "providers": ["custom": ["base_url": "https://llm.example.com/v1"]], "codex_path": "/old/codex"])
        defer { r.remove() }
        let (path, ran) = try marker(r)
        r.good = [path, "/old/codex"]
        r.tell()
        check(r.setup.program(.claude) == .auto && r.setup.program(.codex) == .set("/old/codex") && r.setup.text(.codex) == "/old/codex", "what the file has is what the fields show")
        let before = r.file
        r.setup.programDraft[.claude] = "  \(path)\n"
        check(r.setup.dirty(.claude), "a typed path is a change")
        r.setup.saveProgram(.claude)
        check(r.settled(.claude) && r.setup.programNote[.claude] == .saved, "saved")
        let after = r.file
        check(after["claude_path"] as? String == path, "the path, without the spaces around it")
        check(Set(after.keys).subtracting(["claude_path"]) == Set(before.keys) && NSDictionary(dictionary: after.filter { $0.key != "claude_path" }).isEqual(to: before), "every other key and the unknown one are as they were")
        check(r.setup.program(.claude) == .set(path) && !r.setup.dirty(.claude) && r.setup.programDraft[.claude] == nil, "robind says that it uses it")
        check(!FileManager.default.fileExists(atPath: ran.path), "the program was never run to see whether it works")
    }

    private static func aPathThatRobindRefusesIsNotKept() throws {
        let r = try Rig(file: ["claude_path": "/good/claude", "effort": "high"])
        defer { r.remove() }
        r.good = ["/good/claude"]
        r.tell()
        r.setup.programDraft[.claude] = secretPath
        r.setup.saveProgram(.claude)
        check(r.settled(.claude) && r.setup.programNote[.claude] == .refused, "the field says that robind refuses it")
        check(r.setup.programError(.claude)?.contains("Robin looks for Claude by itself") == true, "and what Robin does instead")
        check(r.file["claude_path"] as? String == "/good/claude" && r.file["effort"] as? String == "high", "the path that worked is still in the file")
        check(r.setup.programDraft[.claude] == secretPath && r.setup.program(.claude) == .set("/good/claude"), "the field keeps what was typed, and robind still uses the good one")
        // A new file with nothing before it: the refused value is taken out again.
        let s = try Rig(file: ["effort": "high"])
        defer { s.remove() }
        s.tell()
        s.setup.programDraft[.codex] = "/zqpath/codex"
        s.setup.saveProgram(.codex)
        check(s.settled(.codex) && s.setup.programNote[.codex] == .refused && s.file["codex_path"] == nil && s.file["effort"] as? String == "high", "nothing was there before, so nothing stays")
        // A file that cannot be written says so, and the file is the same bytes.
        let t = try Rig(file: ["effort": "high"])
        defer { t.remove() }
        t.good = ["/ok"]
        t.tell()
        let bytes = t.bytes
        SettingsFile.sync = { _ in -1 }
        t.setup.programDraft[.claude] = "/ok"
        t.setup.saveProgram(.claude)
        let done = t.settled(.claude)
        SettingsFile.sync = { fsync($0) }
        check(done && t.bytes == bytes, "a write that fails leaves the file as it was")
        if case .failed? = t.setup.programNote[.claude] { check(true, "and says so") } else { check(false, "and says so: \(String(describing: t.setup.programNote[.claude]))") }
    }

    private static func aPathIsClearedOrNotAPath() throws {
        let r = try Rig(file: ["claude_path": "/good/claude", "brain": "codex"])
        defer { r.remove() }
        r.good = ["/good/claude"]
        r.tell()
        r.setup.programDraft[.claude] = "claude"
        let bytes = r.bytes
        r.setup.saveProgram(.claude)
        check(r.setup.programNote[.claude] == .notAPath(.notAbsolute) && r.bytes == bytes && r.sent.allSatisfy { $0["type"] as? String != "settings_reload" }, "a name that is not a path writes and asks nothing")
        check(r.setup.programError(.claude) == "Type the full path, starting with /.", "and says what is wrong")
        r.setup.clearProgram(.claude)
        check(r.settled(.claude) && r.setup.programNote[.claude] == .cleared, "cleared")
        check(r.file["claude_path"] == nil && r.file["brain"] as? String == "codex" && r.setup.program(.claude) == .auto && r.setup.text(.claude) == "", "the key is out of the file, the rest stays")
        // Empty text means clear.
        let s = try Rig(file: ["codex_path": "/good/codex"])
        defer { s.remove() }
        s.good = ["/good/codex"]
        s.tell()
        s.setup.programDraft[.codex] = "   "
        s.setup.saveProgram(.codex)
        check(s.settled(.codex) && s.file["codex_path"] == nil, "an empty field clears")
    }

    private static func anEnvironmentVariableAnOldRobindAndNoRobindChangeNothing() throws {
        let r = try Rig(file: ["claude_path": "/good/claude"])
        defer { r.remove() }
        r.good = ["/good/claude"]
        r.setup.environment = { ["ROBIN_CLAUDE": " /env/claude "] }
        r.tell()
        let bytes = r.bytes
        check(r.setup.program(.claude) == .fixed("ROBIN_CLAUDE") && !r.setup.canEdit(.claude) && r.setup.program(.codex) == .auto && r.setup.canEdit(.codex), "the variable wins, for Claude only")
        r.setup.programDraft[.claude] = "/good/claude2"
        r.setup.saveProgram(.claude)
        r.setup.clearProgram(.claude)
        check(r.bytes == bytes, "a variable is never overwritten by the file and the file is not touched")
        r.setup.environment = { ["ROBIN_CLAUDE": "  "] }
        check(r.setup.program(.claude) == .set("/good/claude"), "a blank variable does not count")

        let o = try Rig(file: ["claude_path": "/good/claude"])
        defer { o.remove() }
        o.old = true
        o.tell()
        let oldBytes = o.bytes
        check(o.setup.program(.claude) == .unreported && !o.setup.canEdit(.claude) && !o.setup.supported, "an older robind: no path can be saved and no dot is shown")
        o.setup.programDraft[.claude] = "/good/claude"
        o.setup.saveProgram(.claude)
        o.setup.choose(.off)
        o.setup.tryIt()
        check(o.bytes == oldBytes && o.links.isEmpty && o.types("dot_test").isEmpty, "and it changes and opens nothing")

        let d = try Rig()
        defer { d.remove() }
        d.good = ["/good/claude"]
        d.tell()
        d.model.disconnected()
        check(Tests.within(2) { d.model.offline }, "robind is gone")
        let was = d.bytes
        d.setup.programDraft[.claude] = "/good/claude"
        d.setup.saveProgram(.claude)
        d.setup.choose(.off)
        d.setup.tryIt()
        check(!d.setup.canEdit(.claude) && d.bytes == was && d.links.isEmpty, "without robind nothing is saved or opened")
        d.model.connected()
        d.tell()
        check(d.setup.canEdit(.claude) && d.setup.programDraft[.claude] == "/good/claude" && d.bytes == was && d.links.isEmpty, "back again, the field kept what was typed and nothing happened by itself")
    }

    // MARK: the dot

    private static func theDotIsChosenAndItsConfirmationIsOnlyTheUsers() throws {
        let r = try Rig(file: ["dot_confirmed": "2026-12-20", "providers": ["custom": ["model": "x"]], "mystery": true])
        defer { r.remove() }
        r.tell()
        check(r.setup.saved == .link && r.setup.confirmedOn == "20 Dec", "a day the user said it worked is shown")
        r.setup.choose(.off)
        check(r.settledDot() && r.setup.saveNote == .saved, "off")
        check(r.file["dot_channel"] as? String == "off" && r.file["dot_confirmed"] == nil && r.file["mystery"] as? Bool == true && r.file["providers"] != nil, "a new destination takes the confirmation away, and every other key stays")
        check(r.setup.saved == .off && r.setup.confirmedOn == nil, "robind says off, and nothing is confirmed")
        r.setup.choose(.link)
        check(r.settledDot() && r.file["dot_channel"] as? String == "link" && r.setup.confirmedOn == nil, "back to the ChatGPT app: not confirmed again by itself")
        // Choosing what is already chosen writes nothing.
        let bytes = r.bytes
        r.setup.choose(.link)
        check(r.bytes == bytes, "the same channel is no change")
        // A file that says email without addresses is read as the link, never as a working email.
        let e = try Rig(file: ["dot_channel": "email"])
        defer { e.remove() }
        e.tell()
        check(e.setup.saved == .link && e.setup.confirmedOn == nil && !e.setup.canTestEmail, "email without addresses is not email")
    }

    private static func tryItOpensTheFixedHelloOnceAndOnlyAClickConfirms() throws {
        let r = try Rig(file: ["effort": "low"])
        defer { r.remove() }
        r.tell()
        check(r.links.isEmpty && r.setup.attempt == .none, "nothing opens before the click")
        r.setup.tryIt()
        check(Tests.within(3) { if case .asking = r.setup.attempt { true } else { false } }, "macOS opened the link")
        check(r.links.count == 1 && r.links[0].text == "Hello from Robin" && r.links[0].ref.hasPrefix("T-"), "one link, with the fixed hello and nothing else")
        check(r.types("dot_drafted").isEmpty && r.types("dot_draft").isEmpty, "robind is told nothing: this is not one of its requests")
        guard case .asking(let ref) = r.setup.attempt else { return check(false, "asking") }
        let bytes = r.bytes
        r.setup.confirmThere("T-OTHER9")
        check(r.bytes == bytes && r.setup.confirmedOn == nil, "the word of another request confirms nothing")
        // The window is shown again, and robind comes back: nothing opens by itself and nothing is confirmed.
        r.model.disconnected()
        r.model.connected()
        r.tell()
        check(Tests.within(0.3) { false } == false && r.links.count == 1 && r.bytes == bytes, "a reconnect opens and confirms nothing")
        r.setup.confirmThere(ref)
        check(Tests.within(3) { r.setup.confirmedOn != nil } && r.file["dot_confirmed"] as? String == "2026-12-24" && r.setup.confirmedOn == "24 Dec", "the user's click confirms, with the day")
        check(r.file["effort"] as? String == "low" && r.setup.attempt == .none, "and nothing else changed")
        r.setup.confirmThere(ref)
        check(r.links.count == 1, "no second link")
        // Every refusal of the checks is shown and confirms nothing.
        for problem in [DotLink.Problem.noApp, .notOpenAI, .refused, .typing] {
            let f = try Rig()
            defer { f.remove() }
            f.tell()
            f.tryReply = problem
            f.setup.tryIt()
            check(Tests.within(3) { f.setup.attempt == .failed(problem) }, "\(problem) is shown")
            let was = f.bytes
            f.setup.confirmThere("T-ANYTHING")
            f.setup.notThere()
            check(f.bytes == was && f.setup.confirmedOn == nil, "\(problem): nothing to confirm")
        }
        // "It isn't": nothing is confirmed, and it says what that usually means.
        let n = try Rig()
        defer { n.remove() }
        n.tell()
        n.setup.tryIt()
        check(Tests.within(3) { if case .asking = n.setup.attempt { true } else { false } }, "opened")
        n.setup.notThere()
        check(n.setup.attempt == .notThere && n.file["dot_confirmed"] == nil, "it isn't there")
        // Try it needs the ChatGPT app channel.
        let o = try Rig(file: ["dot_channel": "off"])
        defer { o.remove() }
        o.tell()
        o.setup.tryIt()
        check(!o.setup.canTry && o.links.isEmpty, "no Try it when the dot is off")
    }

    private static func anAnswerOfAnotherMomentConfirmsNothing() throws {
        let r = try Rig()
        defer { r.remove() }
        r.tell()
        r.holding = true
        r.setup.tryIt()
        check(Tests.within(3) { r.holdTry != nil }, "the link is on its way")
        r.setup.tryIt()
        check(r.links.count == 1, "a second click while it opens opens nothing")
        r.setup.choose(.off)
        check(r.settledDot() && r.setup.saved == .off, "the user turned the dot off meanwhile")
        r.holdTry?.resume(returning: nil)
        _ = Tests.within(0.3) { false }
        check(r.setup.attempt == .none, "the late answer is dropped")
        let was = r.bytes
        r.setup.confirmThere("T-ANYTHING")
        check(r.bytes == was && r.setup.confirmedOn == nil, "and confirms nothing")
        // The tab closes while the user is asked: the question goes, and so does the way to say yes.
        r.holding = false
        r.setup.choose(.link)
        check(r.settledDot(), "link again")
        r.setup.tryIt()
        check(Tests.within(3) { if case .asking = r.setup.attempt { true } else { false } }, "asking")
        guard case .asking(let ref) = r.setup.attempt else { return check(false, "asking") }
        r.setup.leave()
        let b = r.bytes
        r.setup.confirmThere(ref)
        check(r.bytes == b && r.setup.attempt == .none, "a closed tab confirms nothing")
    }

    private static func ignoredMailIsNeverQueried() throws {
        let r = try Rig(file: [:])
        defer { r.remove() }
        r.ignoresMail = true
        r.tell()
        r.setup.choose(.email)
        r.setup.lookUpAccounts()
        check(r.accountAsks == 0 && r.setup.accountsNote == .ignored && r.setup.accounts == nil,
              "When Mail is ignored, looking up accounts stops before Robin asks Mail")
    }

    private static func emailIsSavedAsAWholeOrNotAtAll() throws {
        let r = try Rig(file: ["dot_confirmed": "2026-12-20", "mystery": [1, 2]])
        defer { r.remove() }
        r.tell()
        check(r.accountAsks == 0, "Mail is not asked by itself")
        r.setup.choose(.email)
        check(r.setup.shown == .email && r.setup.saved == .link && r.file["dot_channel"] == nil && r.accountAsks == 0, "choosing email writes nothing and asks Mail nothing")
        // Nothing can be saved before the accounts were looked up.
        r.setup.address = secretDot
        r.setup.from = secretMe
        let bytes = r.bytes
        r.setup.saveEmail()
        check(r.setup.saveNote == .problem(.notYetLooked) && r.bytes == bytes, "an account that Mail has not named is not taken")
        // Mail says no, in each way it can.
        for (error, note) in [("not_running", AccountsNote.notRunning), ("not_allowed", .notAllowed), ("ignored_app", .ignored), ("timeout", .noAnswer)] {
            r.accountsReply = (false, error, nil)
            r.setup.lookUpAccounts()
            check(r.setup.accountsNote == note && r.setup.accounts == nil, "\(error)")
        }
        r.accountsReply = (true, nil, ["accounts": []])
        r.setup.lookUpAccounts()
        check(r.setup.accountsNote == .empty, "an empty list")
        r.accountsReply = (true, nil, ["accounts": [secretMe, secretMe.uppercased(), "not an address", "zqother@example.com"]])
        r.setup.lookUpAccounts()
        check(r.setup.accounts == [secretMe, "zqother@example.com"], "only usable addresses, listed once")
        // A wrong form writes nothing, whichever part is wrong.
        for (a, f, why) in [("dot", secretMe, DotSaveNote.Problem.address), (secretDot, "me", .from), (secretDot, "zqstranger@example.com", .notInMail)] {
            r.setup.address = a
            r.setup.from = f
            let b = r.bytes
            r.setup.saveEmail()
            check(r.setup.saveNote == .problem(why) && r.bytes == b, "\(why) writes nothing")
        }
        // A write that fails writes none of the three keys.
        r.setup.address = secretDot
        r.setup.from = secretMe
        let before = r.bytes
        SettingsFile.sync = { _ in -1 }
        r.setup.saveEmail()
        let failed = r.settledDot()
        SettingsFile.sync = { fsync($0) }
        check(failed && r.bytes == before, "a failed write leaves all three keys as they were")
        if case .failed? = r.setup.saveNote { check(true, "and says so") } else { check(false, "and says so") }
        // The whole of it, in one write.
        r.setup.saveEmail()
        check(r.settledDot() && r.setup.saveNote == .saved, "saved")
        let f = r.file
        check(f["dot_channel"] as? String == "email" && f["dot_address"] as? String == secretDot && f["dot_from"] as? String == secretMe, "channel, address and sender together")
        check(f["dot_confirmed"] == nil && f["mystery"] as? [Int] == [1, 2], "the old confirmation is gone and the unknown key stays")
        check(r.setup.saved == .email && !r.setup.editingEmail && r.setup.canTestEmail && r.setup.confirmedOn == nil, "robind says email, and nothing is confirmed")
    }

    private static func aNewDestinationClearsTheConfirmation() throws {
        let r = try Rig(file: ["dot_channel": "email", "dot_address": secretDot, "dot_from": secretMe, "dot_confirmed": "2026-12-22"])
        defer { r.remove() }
        r.tell()
        check(r.setup.saved == .email && r.setup.confirmedOn == "22 Dec", "a confirmed email")
        r.setup.choose(.email)
        // The same destination again: nothing changes.
        r.setup.address = secretDot
        r.setup.from = secretMe
        let bytes = r.bytes
        r.setup.saveEmail()
        check(r.bytes == bytes && r.setup.confirmedOn == "22 Dec", "the same address and sender change nothing")
        // Another address with the sender that was checked when it was saved.
        r.setup.address = "zqnew@example.com"
        r.setup.saveEmail()
        check(r.settledDot() && r.file["dot_address"] as? String == "zqnew@example.com" && r.file["dot_confirmed"] == nil && r.setup.confirmedOn == nil, "another address clears it")
        // Another sender, one of Mail's, clears it too.
        let s = try Rig(file: ["dot_channel": "email", "dot_address": secretDot, "dot_from": secretMe, "dot_confirmed": "2026-12-22"])
        defer { s.remove() }
        s.tell()
        s.setup.choose(.email)
        s.setup.from = "zqother@example.com"
        s.setup.saveEmail()
        check(s.setup.saveNote == .problem(.notYetLooked), "a sender that Mail has not named is not taken, and the confirmation stays")
        s.setup.lookUpAccounts()
        s.setup.from = "zqother@example.com"
        s.setup.saveEmail()
        check(s.settledDot() && s.file["dot_from"] as? String == "zqother@example.com" && s.file["dot_confirmed"] == nil && s.setup.confirmedOn == nil, "another sender clears it")
    }

    private static func theTestEmailIsAskedForByAClickOnly() throws {
        let r = try Rig(file: ["dot_channel": "email", "dot_address": secretDot, "dot_from": secretMe])
        defer { r.remove() }
        r.tell()
        r.model.disconnected()
        r.model.connected()
        r.tell()
        check(r.types("dot_test").isEmpty && r.links.isEmpty && r.accountAsks == 0, "no test, no link and no look at Mail by themselves, also after a reconnect")
        let bytes = r.bytes
        r.setup.confirmAnswered()
        check(r.bytes == bytes, "nobody answered yet")
        r.setup.testEmail()
        check(r.types("dot_test").count == 1 && same(r.types("dot_test")[0], ["type": "dot_test"]), "one message, with nothing in it")
        check(r.setup.attempt == .emailAsked, "the row says that the card was asked for")
        r.setup.testEmail()
        check(r.types("dot_test").count == 1, "a second click while it waits asks nothing more")
        r.model.disconnected()
        r.model.connected()
        r.tell()
        check(r.types("dot_test").count == 1 && r.bytes == bytes, "a reconnect asks again for nothing and confirms nothing")
        // A form that is being edited sends no test: the card would show other addresses than the file has.
        r.setup.choose(.email)
        r.setup.address = "zqnew@example.com"
        check(!r.setup.canTestEmail, "no test while the form differs from the file")
        r.setup.cancelEmail()
        // The user says that the dot answered, and only then is it confirmed.
        r.setup.confirmAnswered()
        check(Tests.within(3) { r.setup.confirmedOn == "24 Dec" } && r.file["dot_confirmed"] as? String == "2026-12-24", "the user's word, with the day")
        // The link channel and the off channel send no test.
        for channel in ["link", "off"] {
            let l = try Rig(file: ["dot_channel": channel, "dot_address": secretDot, "dot_from": secretMe])
            defer { l.remove() }
            l.tell()
            l.setup.testEmail()
            check(l.types("dot_test").isEmpty && l.setup.attempt == .none, "\(channel) sends no test email")
        }
        // The message is the one robind's tests read.
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../crates/robind/tests/fixtures/contracts.json")
        let all = (try? JSONSerialization.jsonObject(with: Data(contentsOf: url))) as? [String: [String: [String: Any]]]
        check(same(r.types("dot_test").first, all?["to_daemon"]?["dot_test"]), "the contract of both sides")
    }
}
