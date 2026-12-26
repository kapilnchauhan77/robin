import AppKit
import AVFoundation

// Tests of settings.json, rules.md, robin-hook, the restart of robind and what Robin must not do to its own settings.
// Everything is in a temporary folder with its own socket. robind and robin-hook are stand-ins: robind is a copy of this
// program (see `runAsHelper`). No window comes on the screen, no key or click is posted, no microphone is opened.

/// The app's side of a robind: takes one connection after another and keeps what the app sends.
final class FakeSocket: @unchecked Sendable {
    private let lock = NSLock()
    private var got: [[String: Any]] = []

    init(_ path: String) {
        let s = FakeSocket.listen(path)
        Thread.detachNewThread { [self] in
            while true {
                let c = accept(s, nil, nil)
                if c < 0 { return }
                Thread.detachNewThread { [self] in read(c) }
            }
        }
    }

    static func listen(_ path: String) -> Int32 {
        unlink(path)
        let s = socket(AF_UNIX, SOCK_STREAM, 0)
        var a = sockaddr_un()
        a.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &a.sun_path) { $0.copyBytes(from: path.utf8.prefix(100)) }
        let r = withUnsafePointer(to: &a) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(s, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }
        precondition(r == 0 && Darwin.listen(s, 4) == 0, "no test socket")
        return s
    }

    private func read(_ c: Int32) {
        let f = FileHandle(fileDescriptor: c)
        while let h = try? f.read(upToCount: 4), h.count == 4, let b = try? f.read(upToCount: h.reduce(0) { $0 << 8 | Int($1) }) {
            if let m = (try? JSONSerialization.jsonObject(with: b)) as? [String: Any] { lock.withLock { got.append(m) } }
        }
    }

    /// What came of these types since the last call.
    func take(_ types: String...) -> [[String: Any]] {
        lock.withLock {
            let out = got.filter { types.contains($0["type"] as? String ?? "") }
            got.removeAll { types.contains($0["type"] as? String ?? "") }
            return out
        }
    }
}

extension Tests {
    /// Words that stand for a setting, a rule, a name, me.md and speech, and what a printed value of settings.json would
    /// have in it. No log line may have one (W13).
    private static let markers = ["zqsetting", "zqrule", "zqname", "zqabout", "zqspoken", "zqhook", "ambient_help", "speak_answers", "summaries", "on=true", "on=false"]
    private static let dir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("rs-\(getpid())")
    private static let programs = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS")

    /// Started as "robind" this program is the stand-in: it notes its start, listens, and ends on SIGTERM. With a file
    /// "crash" beside its socket it ends at once.
    static func runAsHelper() {
        let a = CommandLine.arguments
        guard a[0].hasSuffix("/robind"), a.count > 2 else { return }
        let dir = (a[2] as NSString).deletingLastPathComponent
        let f = fopen(dir + "/starts", "a")!
        fputs("\(getpid())\n", f)
        fclose(f)
        if access(dir + "/crash", F_OK) == 0 { exit(1) }
        alarm(120)   // also when the tests were killed
        let s = FakeSocket.listen(a[2])
        while true { _ = accept(s, nil, nil) }
    }

    static func settingsFileTests() {
        try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: programs, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        logHasNone(of: markers, but: ["transcript", "agent alerts", "first settings written"], settingsFileParts)
    }

    /// Runs `work` with the log in a file, and looks at every line of it afterwards.
    static func logHasNone(of words: [String], but there: [String], _ work: () -> Void) {
        let f = FileManager.default.temporaryDirectory.appendingPathComponent("robin-log-\(getpid())")
        let keep = dup(STDERR_FILENO), l = open(f.path, O_WRONLY | O_CREAT | O_TRUNC | O_APPEND, 0o600)
        dup2(l, STDERR_FILENO)
        close(l)
        work()
        dup2(keep, STDERR_FILENO)
        close(keep)
        let log = ((try? String(contentsOf: f, encoding: .utf8)) ?? "").lowercased()
        try? FileManager.default.removeItem(at: f)
        for w in there { check(log.contains(w), "the log has \(w), so it was written during these tests") }
        for w in words { check(!log.contains(w), "\(w) is in the log") }
    }

    private static func settingsFileParts() {
        settingsKeepWhatTheyDoNotChange()
        settingsThatCanNotBeRead()
        aFailedWriteChangesNothing()
        aboutMe()
        firstRunValues()
        ruleTable()
        ruleLinesThatAreRefused()
        quietHours()
        appNames()
        agentAlerts()
        voices()
        heardAndLevel()
        aMicrophoneThatDoesNotStart()
        setenv("ROBIN_SOCKET", dir.appendingPathComponent("a.sock").path, 1)
        guard socketPath().hasPrefix(dir.path) else { return check(false, "the tests have their own socket") }
        let socket = FakeSocket(socketPath()), daemon = Daemon()
        var connected = false
        daemon.onConnect = { connected = true }
        daemon.start(spawn: false)
        check(wait { connected }, "the app connects")
        frontAppIsNeverRobin(daemon, socket)
        everyNameGoesToRobind(daemon, socket)
        aCommandThatIsLost(daemon)
        stoppedNotifications(daemon, socket)
        robinsHandsStayOffItsOwnSettings(daemon, socket)
        typingThatSettingsCutOffSaysSo(daemon)
        actionsLandOnlyWhereTheyWereJudged(daemon, socket)
        aWindowThatWasNotReadInFullSaysSo()
        nothingHappensInAnIgnoredApp(daemon, socket)
        whatStillWaitsStopsWithTheTask(daemon, socket)
        keysInSettings(daemon, socket)
        restarts()
    }

    private static func wait(_ s: Double = 20, _ ok: () -> Bool) -> Bool {
        let end = Date().addingTimeInterval(s)
        while !ok() { if Date() > end { return false }; RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        return true
    }
    private static func pump(_ s: Double) { _ = wait(s) { false } }

    private static func result<T: Sendable>(_ work: @escaping @Sendable () async -> T) -> T? {
        var out: T?
        Task { @MainActor in out = await work() }
        _ = wait { out != nil }
        return out
    }

    private static func folder(_ name: String) -> URL {
        let u = dir.appendingPathComponent(name)
        try! FileManager.default.createDirectory(at: u, withIntermediateDirectories: true)
        return u
    }
    private static func names(_ u: URL) -> [String] { ((try? FileManager.default.contentsOfDirectory(atPath: u.path)) ?? []).sorted() }
    private static func mode(_ u: URL) -> Int { (try? FileManager.default.attributesOfItem(atPath: u.path))?[.posixPermissions] as? Int ?? -1 }
    private static func put(_ s: String, _ u: URL) { try! Data(s.utf8).write(to: u) }
    private static func bytes(_ u: URL) -> String? { (try? Data(contentsOf: u)).map { String(decoding: $0, as: UTF8.self) } }
    private static func fails(_ work: () throws -> Void) -> Bool { do { try work(); return false } catch { return true } }

    // MARK: settings.json

    /// W3
    static func settingsKeepWhatTheyDoNotChange() {
        let d = folder("w3"), real = d.appendingPathComponent("real.json"), link = d.appendingPathComponent("settings.json")
        put(#"{"zqsetting":{"list":[1,{"on":true}],"none":null},"big":9007199254740993,"huge":18446744073709551615,"half":0.1,"speak_answers":true}"#, real)
        chmod(real.path, 0o644)
        try! FileManager.default.createSymbolicLink(at: link, withDestinationURL: real)
        let rev = try? SettingsFile.set("speak_answers", false, at: link)
        let text = bytes(real) ?? ""
        for part in ["9007199254740993", "18446744073709551615", "\"half\" : 0.1", "\"none\" : null", "\"on\" : true", "\"speak_answers\" : false"] {
            check(text.contains(part), "kept or set: \(part)")
        }
        check(mode(real) == 0o600, "settings.json is private, also when it was not")
        check((try? FileManager.default.destinationOfSymbolicLink(atPath: link.path)) == real.path, "a link stays a link")
        check(rev != nil && (try? SettingsFile.read(link).rev) == rev, "the new rev is that of the file")
        check(SettingsFile.rev(Data("abc".utf8)) == "ba7816bf8f01cfea", "rev as robind has it")
        let new = d.appendingPathComponent("Robin/settings.json")
        _ = try? SettingsFile.set("voice", NSNull(), at: new)
        check((try? SettingsFile.read(new).json["voice"]) is NSNull, "a missing file is made")
        check(mode(new) == 0o600 && mode(new.deletingLastPathComponent()) == 0o700, "and its folder, both private")
        check(names(d) == ["Robin", "real.json", "settings.json"], "no temporary file is left")
    }

    static func settingsThatCanNotBeRead() {
        let d = folder("bad"), f = d.appendingPathComponent("settings.json")
        for bad in ["", "[]", #"{"brain":"claude""#, "zqsetting"] {
            put(bad, f)
            check(fails { _ = try SettingsFile.set("brain", "codex", at: f) } && bytes(f) == bad, "\(bad.count) bytes that are no JSON object stay")
        }
        let latin = Data(#"{"a":""#.utf8) + [0xE9] + Data(#""}"#.utf8)
        try! latin.write(to: f)
        check(fails { _ = try SettingsFile.set("brain", "codex", at: f) } && (try? Data(contentsOf: f)) == latin, "text that is not UTF-8 stays")
        let long = #"{"a":""# + String(repeating: "x", count: SettingsFile.limit - 20) + #""}"#
        put(long, f)
        check(fails { _ = try SettingsFile.set("voice", String(repeating: "y", count: 40), at: f) } && bytes(f) == long, "no file that robind finds too big")
        put("{}", f)
        chmod(f.path, 0)
        check(fails { _ = try SettingsFile.set("brain", "codex", at: f) }, "no permission is no empty file")
        chmod(f.path, 0o600)
        check(bytes(f) == "{}", "and it stays as it was")
        try! FileManager.default.removeItem(at: f)
        try! FileManager.default.createSymbolicLink(atPath: f.path, withDestinationPath: d.path + "/nothing")
        check(fails { _ = try SettingsFile.set("brain", "codex", at: f) }, "a link to nothing is no missing file")
        check(fails { try SettingsFile.write(Data("x".utf8), to: f, mode: nil) } && names(d) == ["settings.json"], "and nothing takes its place")
    }

    /// W4. Each step fails for real, but for fsync, which can't be made to.
    static func aFailedWriteChangesNothing() {
        let d = folder("w4"), f = d.appendingPathComponent("rules.md")
        put("old zqrule", f)
        func unchanged(_ step: String) {
            check(fails { try SettingsFile.write(Data(String(repeating: "n", count: 5000).utf8), to: f, mode: nil) }, "\(step): the write says it failed")
        }
        func same(_ step: String) { check(bytes(f) == "old zqrule" && names(d) == ["rules.md"], "\(step): the old bytes and no other file") }
        chmod(d.path, 0o500)
        unchanged("new file")
        chmod(d.path, 0o700)
        same("new file")
        // A full disk fails in the same call.
        signal(SIGXFSZ, SIG_IGN)
        var was = rlimit()
        getrlimit(RLIMIT_FSIZE, &was)
        var small = rlimit(rlim_cur: 1000, rlim_max: was.rlim_max)
        setrlimit(RLIMIT_FSIZE, &small)
        unchanged("write")
        setrlimit(RLIMIT_FSIZE, &was)
        same("write")
        SettingsFile.sync = { _ in errno = EIO; return -1 }
        unchanged("sync")
        SettingsFile.sync = { fsync($0) }
        same("sync")
        chflags(f.path, UInt32(UF_IMMUTABLE))
        unchanged("rename")
        chflags(f.path, 0)
        same("rename")
        check(!fails { try SettingsFile.write(Data("new".utf8), to: f, mode: nil) } && bytes(f) == "new", "and then it works")
    }

    /// W7, the part of the file: me.md is written as it is, and a change from outside shows in `rev`.
    static func aboutMe() {
        let d = folder("w7"), f = d.appendingPathComponent("me.md")
        check((try? SettingsFile.text(f)) ?? nil == nil, "no file yet")
        let text = "\u{FEFF}I am zqabout.\r\n<!-- cafe\u{301} -->\r\n"
        put(text, f)
        chmod(f.path, 0o640)
        guard let first = try? SettingsFile.text(f) else { return check(false, "me.md is read") }
        check(Array(first.text.utf8) == Array(text.utf8), "every byte is in the text")
        try? SettingsFile.write(Data((first.text + "More.\r\n").utf8), to: f, mode: nil)
        check(bytes(f)?.utf8.elementsEqual((text + "More.\r\n").utf8) == true && mode(f) == 0o640, "and in the file, which keeps its permissions")
        check((try? SettingsFile.text(f)?.rev) != first.rev, "a changed file has another rev")
        let draft = d.appendingPathComponent("Robin/me.draft")
        try? SettingsFile.write(Data(text.utf8), to: draft, mode: 0o600)
        check(bytes(draft) == text && mode(draft) == 0o600, "a draft is private")
    }

    /// UserDefaults in memory: no test may write to the real ones.
    private final class Kept: UserDefaults {
        var values: [String: Any]
        init(_ v: [String: Any] = [:]) { values = v; super.init(suiteName: nil)! }
        override func object(forKey k: String) -> Any? { values[k] }
        override func bool(forKey k: String) -> Bool { values[k] as? Bool ?? false }
        override func set(_ v: Any?, forKey k: String) { values[k] = v }
        override func set(_ v: Bool, forKey k: String) { values[k] = v }
        override func removeObject(forKey k: String) { values[k] = nil }
    }

    /// W12
    static func firstRunValues() {
        func run(_ name: String, ambient: Bool?, files: [String]) -> (json: [String: Any]?, support: URL, file: URL, kept: Kept) {
            let s = folder(name + "/support"), f = dir.appendingPathComponent(name + "/Robin/settings.json")
            let kept = Kept(ambient.map { ["ambientHelp": $0] } ?? [:])
            for n in files { put("", s.appendingPathComponent(n)) }
            SettingsFile.firstRun(at: f, support: s, defaults: kept)
            return (try? SettingsFile.read(f).json, s, f, kept)
        }
        let new = run("new", ambient: nil, files: [])
        check(new.json?.isEmpty == true && mode(new.file) == 0o600, "a new user has an empty object")
        let used = run("used", ambient: nil, files: ["audit.jsonl"]).json as? [String: Bool]
        check(used == ["ambient_help": false, "notification_summaries": true], "someone who used Robin keeps the summaries")
        let on = run("on", ambient: true, files: [])
        check(on.json as? [String: Bool] == ["ambient_help": true, "notification_summaries": true], "and Ambient help")
        // Turned off in Settings since, and then the file was deleted.
        put("", on.support.appendingPathComponent("audit.jsonl"))
        try? FileManager.default.removeItem(at: on.file)
        SettingsFile.firstRun(at: on.file, support: on.support, defaults: on.kept)
        check((try? SettingsFile.read(on.file).json)?.isEmpty == true, "the choice from before settings.json does not come back when the file is gone")
        let quiet = run("quiet", ambient: false, files: ["audit.jsonl", "voice_off"])
        check(quiet.json as? [String: Bool] == ["ambient_help": false, "notification_summaries": true, "speak_answers": false], "\"Robin, quiet\" stays")
        check(names(quiet.support) == ["audit.jsonl"], "and its old file goes")
        put(#"{"speak_answers":true}"#, quiet.file)
        SettingsFile.firstRun(at: quiet.file, support: quiet.support, defaults: Kept(["ambientHelp": true]))
        check(bytes(quiet.file) == #"{"speak_answers":true}"#, "a file that is there is left alone")
        // The disk takes no file: nothing is lost, and the next launch does it.
        let s = folder("full/support"), home = folder("full/home"), f = home.appendingPathComponent("Robin/settings.json"), kept = Kept(["ambientHelp": true])
        put("", s.appendingPathComponent("voice_off"))
        chmod(home.path, 0o500)
        check(!SettingsFile.firstRun(at: f, support: s, defaults: kept) && names(s) == ["voice_off"], "a failed write keeps voice_off")
        let s2 = folder("full/new"), new2 = Kept()
        check(!SettingsFile.firstRun(at: f, support: s2, defaults: new2), "a new user on a full disk")
        chmod(home.path, 0o700)
        check(SettingsFile.firstRun(at: f, support: s, defaults: kept) && names(s) == [], "and the next one works")
        check((try? SettingsFile.read(f).json) as? [String: Bool] == ["ambient_help": true, "notification_summaries": true, "speak_answers": false], "with the values")
        // robind ran meanwhile and began its audit file: still a new user.
        put("", s2.appendingPathComponent("audit.jsonl"))
        try? FileManager.default.removeItem(at: f)
        check(SettingsFile.firstRun(at: f, support: s2, defaults: new2) && (try? SettingsFile.read(f).json)?.isEmpty == true, "the second launch does not take a new user for an old one")
    }

    // MARK: rules.md

    /// W5 and W6: the input, the text after adding "zqrule" to Never, and that removing it gives the first bytes back.
    static func ruleTable() {
        let table: [(String, String, String)] = [
            ("one item", "## Never\n- a\n\n## Ask first\n- b\n", "## Never\n- a\n- zqrule\n\n## Ask first\n- b\n"),
            ("no item", "## Never\n\n## Ask first\n- b\n", "## Never\n- zqrule\n\n## Ask first\n- b\n"),
            ("comment on the line", "## Never\n- a <!-- x -->\n", "## Never\n- a <!-- x -->\n- zqrule\n"),
            ("comment from an item on", "## Never\n- a <!-- x\ny\nz -->\ntext\n", "## Never\n- a <!-- x\ny\nz -->\ntext\nzqrule\n"),
            ("nothing after the comment", "## Never\n- a <!-- x\n- y\nz -->\n## Allowed\n", "## Never\n- a <!-- x\n- y\nz -->\n- zqrule\n## Allowed\n"),
            ("comment into the next heading", "## Never\n- a <!-- x\ny --> ## Allowed\n- b\n", "## Never\n- zqrule\n- a <!-- x\ny --> ## Allowed\n- b\n"),
            ("comment that never ends", "## Never\n- a\n- b <!-- x\n- y\n", "## Never\n- a\n- zqrule\n- b <!-- x\n- y\n"),
            ("comment from the heading on", "## Never <!-- x\n- y\n-->\n", "## Never <!-- x\n- y\n-->\n- zqrule\n"),
            ("heading in a comment", "<!--\n## Never\n- a\n-->\n## Never\n- b\n", "<!--\n## Never\n- a\n-->\n## Never\n- b\n- zqrule\n"),
            ("Windows line ends", "## Never\r\n- a\r\n\r\n## Allowed\r\n", "## Never\r\n- a\r\n- zqrule\r\n\r\n## Allowed\r\n"),
            ("no last line end", "## Never\n- a", "## Never\n- a\n- zqrule"),
            ("no last line end, Windows", "x\r\n## Never", "x\r\n## Never\r\n- zqrule"),
            ("tabs", "##\tNever\t\n\t- a\t\n", "##\tNever\t\n\t- a\t\n\t- zqrule\n"),
            ("tab after the dash is no bullet", "## Never\n-\ta\n", "## Never\n-\ta\nzqrule\n"),
            ("stars", "## Never\n* a\n*   b\n", "## Never\n* a\n*   b\n*   zqrule\n"),
            ("numbers", "## Never\n1. a\n2. b\n", "## Never\n1. a\n2. b\n3. zqrule\n"),
            ("number 1000 is no bullet", "## Never\n999. a\n", "## Never\n999. a\n- zqrule\n"),
            ("two headings", "## Never\n- a\n## Allowed\n## Never\n- b\n", "## Never\n- a\n- zqrule\n## Allowed\n## Never\n- b\n"),
            ("deeper heading, other case", "### NEVER\n- a\n", "### NEVER\n- a\n- zqrule\n"),
            ("title in the section", "## Never\n# Title\n- a\n", "## Never\n# Title\n- a\n- zqrule\n"),
            ("unknown section", "## Notes\n- a\n## Never\n- b\n## Notes\n- c\n", "## Notes\n- a\n## Never\n- b\n- zqrule\n## Notes\n- c\n"),
            ("emoji", "## Never\n- \u{1F469}\u{200D}\u{1F4BB} e\u{301}\n", "## Never\n- \u{1F469}\u{200D}\u{1F4BB} e\u{301}\n- zqrule\n"),
        ]
        for (name, before, after) in table {
            let added = (try? RulesFile.add("zqrule", to: .never, in: before)) ?? "refused"
            check(added.utf8.elementsEqual(after.utf8), "add, \(name): \(added.debugDescription)")
            let back = (try? RulesFile.remove("zqrule", from: .never, in: added)) ?? "refused"
            check(back.utf8.elementsEqual(before.utf8), "add and remove, \(name): \(back.debugDescription)")
        }
        let missing: [(String, String)] = [
            ("", "## Ask first\n- a\n"), ("# Rules\n", "# Rules\n\n## Ask first\n- a\n"),
            ("## Never\n- b\n\n", "## Never\n- b\n\n## Ask first\n- a\n"), ("# Rules", "# Rules\n\n## Ask first\n- a"),
        ]
        for (before, after) in missing {
            let got = try? RulesFile.add(" a ", to: .askFirst, in: before)
            check(got == after, "a section that is not there: \(got.debugDescription)")
        }
        let removed: [(String, String, String)] = [
            ("- a <!-- why -->\n- b\n", "<!-- why -->\n- b\n", "its comment stays"),
            ("  - a <!-- why\n- b -->\n", "<!-- why\n- b -->\n", "also one that goes on"),
            ("<!-- why\n--> - a\n- b\n", "<!-- why\n-->\n- b\n", "also one that ends there"),
            ("- <!-- x -->a\n* a\n1. a\na\n- a b\n", "<!-- x -->\n- a b\n", "every line that says it, and no other"),
            ("- b\n- a", "- b", "the last line"),
            ("- b\n## Allowed\n- a\n## never\n- a\n", "- b\n## Allowed\n- a\n## never\n", "where the section goes on, not in another"),
        ]
        for (before, after, what) in removed {
            let got = (try? RulesFile.remove("a", from: .never, in: "## Never\n" + before)) ?? "refused"
            check(got.utf8.elementsEqual(("## Never\n" + after).utf8), "remove: \(what): \(got.debugDescription)")
        }
        check((try? RulesFile.remove("e\u{301}", from: .never, in: "## Never\n- \u{e9}\n- e\u{301}\n"))?.utf8.elementsEqual("## Never\n- \u{e9}\n".utf8) == true, "the same letter in other bytes is another rule")
        check(fails { _ = try RulesFile.remove("a", from: .never, in: "## Never\n- b\n## Allowed\n- a\n") }, "a line that is not there is not removed without a word")
        // robind lists 200 characters of a line. The cut can be after a space.
        let start = String(repeating: "x", count: 199) + " ", long = "## Never\n- \(start)one\n- b\n"
        check(RulesFile.listed(start + "one") == start, "what robind lists")
        check((try? RulesFile.remove(start, from: .never, in: long)) == "## Never\n- b\n", "a long rule goes by its start")
        check(fails { _ = try RulesFile.remove(start, from: .never, in: long + "- \(start)two\n") }, "not when two rules start like that")
        check(fails { _ = try RulesFile.remove("xxx", from: .never, in: long) }, "a short text is no start of a line")
        let apps = "## Ignore apps\n- `Key Chain`\n"
        check((try? RulesFile.remove("Key Chain", from: .ignoreApps, in: apps)) == "## Ignore apps\n", "an app in backticks")
        check((try? RulesFile.add("Key Chain", to: .ignoreApps, in: apps)) == apps, "an app that is there is not added again")
        check((try? RulesFile.add("send in `Mail`", to: .never, in: "## Never\n- send in Mail\n")) == "## Never\n- send in Mail\n- send in `Mail`\n", "a rule for one app is another rule")
    }

    static func ruleLinesThatAreRefused() {
        for bad in ["", "  ", "a\nb", "a\r\n## Never", "a\u{2028}b", "# a", "a <!-- b", "a --> b"] {
            check(fails { _ = try RulesFile.add(bad, to: .never, in: "## Never\n") }, "\(bad.debugDescription) is refused")
        }
        for open in ["## Notes\n- a <!-- b\n", "## Never <!-- a\n- b\n"] {
            check(fails { _ = try RulesFile.add("a", to: .never, in: open) }, "no line goes into a comment that never ends")
        }
        check((try? RulesFile.add("- a", to: .never, in: "## Never\nb\n")) == "## Never\nb\n- - a\n", "a rule that starts with a dash reads back whole")
    }

    static func quietHours() {
        let file = "## Quiet hours\r\n* 22:00-07:00 <!-- nights -->\r\n"
        check((try? RulesFile.setQuiet(old: "22:00-07:00", new: "23:00-06:00", in: file)) == "## Quiet hours\r\n* 23:00-06:00 <!-- nights -->\r\n", "a new range in the old one's place")
        check((try? RulesFile.setQuiet(old: "22:00-07:00", new: nil, in: file)) == "## Quiet hours\r\n<!-- nights -->\r\n", "off")
        check((try? RulesFile.setQuiet(old: nil, new: "22:00-07:00", in: "")) == "## Quiet hours\n- 22:00-07:00\n", "on")
        check(fails { _ = try RulesFile.setQuiet(old: "21:00-07:00", new: "23:00-06:00", in: file) }, "a range that an editor changed is not replaced")
        check((try? RulesFile.setQuiet(old: "1 pm - 2 pm", new: "13:00-15:00", in: "## Quiet hours\n1 pm <!-- lunch -->- 2 pm\n")) == "## Quiet hours\n13:00-15:00<!-- lunch -->\n", "a comment inside the range stays")
    }

    // MARK: robin-hook, voice, microphone

    static func agentAlerts() {
        let hook = programs.appendingPathComponent("robin-hook")
        func program(_ body: String) { put("#!/bin/sh\n" + body, hook); chmod(hook.path, 0o755) }
        try? FileManager.default.removeItem(at: hook)
        check(result { await AgentAlerts.set("claude", on: true) } == false, "no program")
        program(#"echo zqhook >&2; [ "$*" = "status --json" ] && echo '{"claude":"on","codex":"unreadable","can_install":false}'"#)
        check(result { await AgentAlerts.status() } == AgentAlerts.State(claude: "on", codex: "unreadable", canInstall: false), "the status line")
        for (what, body) in [("a word robind does not know", #"echo '{"claude":"maybe","codex":"off","can_install":true}'"#), ("no JSON", "echo zqhook"), ("a failure", #"echo '{"claude":"on","codex":"off","can_install":true}'; exit 1"#)] {
            program(body)
            check(result { await AgentAlerts.status() } == .some(nil), "no state from \(what)")
        }
        let args = dir.appendingPathComponent("args").path
        program("echo zqhook; echo \"$*\" >> '\(args)'; [ \"$1\" = install ]")
        check(result { await AgentAlerts.set("codex", on: true) } == true, "exit 0 is a hook that is there")
        check(result { await AgentAlerts.set("claude", on: false) } == false, "exit 1 is not")
        check(bytes(URL(fileURLWithPath: args)) == "install --only codex\nuninstall --only claude\n", "one app at a time")
    }

    static func voices() {
        guard let v = AVSpeechSynthesisVoice.speechVoices().first(where: { $0.language.hasPrefix("en") && $0.identifier != Voice.voice(nil)?.identifier }) else { return check(false, "macOS has two English voices") }
        check(Voice.voice(v.identifier)?.identifier == v.identifier, "the voice that was picked")
        // A fixed English sentence never takes a voice of another language, whichever was picked.
        if let other = AVSpeechSynthesisVoice.speechVoices().first(where: { !$0.language.hasPrefix("en") }) {
            check(Voice.voice(other.identifier)?.language.hasPrefix("en") == true, "an English sentence keeps an English voice")
        }
        check(Voice.voice("com.example.gone")?.identifier == Voice.voice(nil)?.identifier, "one that is gone gives way to the best one")
    }

    static func heardAndLevel() {
        for (said, want) in [("Robin, open Mail.", "Robin, open Mail."), ("Okay. Robin, quit Mail.", "Robin, quit Mail."), ("hey robyn what time is it", "hey robyn what time is it"),
                             ("I saw a robin in the garden.", nil), ("Robins are birds.", nil)] as [(String, String?)] {
            check(Ears.toRobin(said) == want, "\(said) is for Robin or not")
        }
        let e = Ears(daemon: Daemon(), audioFile: nil)
        var heard: [String] = [], levels: [Float] = []
        e.onHeard = { heard.append($0) }
        e.handle("Robin, open zqspoken", final: false)
        pump(0.1)
        check(heard.isEmpty, "not while it is said")
        e.handle("Robin, open zqspoken now", final: true)
        check(wait(5) { heard == ["Robin, open zqspoken now"] }, "the whole sentence, once it is over")

        var t = 0.0
        func sound(_ level: Float, _ s: Double) { for _ in 0..<Int(s * 50) { t += 20; e.hear([Float](repeating: level, count: 320), count: 320, rate: 16_000, arrivalMs: t) } }
        sound(0.1, 1)
        e.onLevel = { levels.append($0) }
        sound(0.1, 1)
        pump(0.1)
        check((10...16).contains(levels.count) && levels.allSatisfy { abs($0 - 0.75) < 0.01 }, "-20 dB, about 15 times a second (\(levels.count))")
        levels = []
        sound(0.001, 0.1)
        e.setPaused(true)
        pump(0.1)
        check(levels.count >= 2 && levels.allSatisfy { $0 == 0 }, "a quiet room, and a pause, show nothing")
        e.setPaused(false)
        levels = []
        sound(0.1, 0.2)
        e.onLevel = nil
        pump(0.1)
        check(levels.isEmpty, "nothing after the window closed")
    }

    // MARK: names of apps

    static func appNames() {
        let d = folder("apps")
        func app(_ file: String, _ info: [String: String]?) -> URL {
            let u = d.appendingPathComponent(file + ".app"), c = u.appendingPathComponent("Contents")
            try? FileManager.default.createDirectory(at: c, withIntermediateDirectories: true)
            if let info { try? PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: c.appendingPathComponent("Info.plist")) }
            return u
        }
        _ = app("zqcode Studio", ["CFBundleIdentifier": "test.a", "CFBundleDisplayName": "zqcode", "CFBundleName": "zqother"])
        _ = app("zqterm", ["CFBundleIdentifier": "test.b", "CFBundleName": "zqterm2"])
        _ = app("zqplain", ["CFBundleIdentifier": "test.c", "CFBundleName": ""])
        _ = app("zqchat", ["CFBundleIdentifier": "test.d", "CFBundleDisplayName": "\u{200E}zqchat"])
        let local = app("zqcal", ["CFBundleIdentifier": "test.e", "CFBundleName": "zqcal"])
        for l in Locale.preferredLanguages.prefix(1) {
            let r = local.appendingPathComponent("Contents/Resources/\(l).lproj")
            try? FileManager.default.createDirectory(at: r, withIntermediateDirectories: true)
            put(#""CFBundleName" = "zqkalender";"#, r.appendingPathComponent("InfoPlist.strings"))
        }
        let runs = app("zqfile", ["CFBundleIdentifier": "test.f", "CFBundleName": "zqbundle"])
        let all = InstalledApps.all(in: [d.path, "/none"], running: [(runs, "zqrunning"), (nil, "\u{200F}zqloose"), (nil, "Robin")]), list = all.map(\.name)
        check(list == ["zqchat", "zqcode", "zqkalender", "zqloose", "zqplain", "zqrunning", "zqterm2"], "the names of running apps, not of files: \(list)")
        check(all.first { $0.name == "zqrunning" }?.bundleID == "test.f" &&
              all.first { $0.name == "zqcode" }?.bundleID == "test.a" &&
              all.first { $0.name == "zqloose" }?.bundleID == "",
              "App notes use the bundle ID even when the app has a different display name or running name")
        check(ScreenLook.ignored(["\u{200E}ZQchat", nil], ["zqchat"]) && ScreenLook.ignored(["zqchat"], ["\u{200E}zqchat"]), "invisible marks and case hide no app from the list")
        check(!ScreenLook.ignored([nil, "zqcode"], ["zqchat"]), "another app stays in the picture")
        check(ScreenLook.ignored(["zq\u{2060}ch\u{AD}at"], ["zqchat"]), "any invisible format character")

        func names(_ name: String) -> [String]? { all.first { $0.name == name }?.all }
        check(names("zqterm2") == ["zqterm2", "zqterm"] && names("zqcode") == ["zqcode", "zqcode Studio", "zqother"], "each name once, the one it runs with first")
        check(names("zqrunning") == ["zqrunning", "zqfile", "zqbundle"] && names("zqchat") == ["zqchat"], "an app that runs, and one with a mark in its name")
    }

    /// V32. The status lines are those of `Ears`.
    static func aMicrophoneThatDoesNotStart() {
        let w = EarsWatch(), late = "The microphone is not ready yet"
        var now: String?
        w.patience = 0.2
        w.changed = { now = $0 }
        w.status("Starting microphone")
        w.status("Listening, still loading")
        pump(0.4)
        check(now == nil, "sound came: a quiet room is no fault")
        w.status("Switching microphone")
        for _ in 0..<8 { pump(0.05); w.status("Switching microphone") }
        check(now == late, "tries that go on for longer than that are one")
        w.status("Starting microphone")
        check(now == late, "and another try is not sound")
        w.status("Listening")
        check(now == nil, "sound is")
        w.status("Starting microphone")
        w.status("Paused")
        pump(0.4)
        check(now == nil, "a pause waits for nothing")
        w.status("No microphone")
        w.status("Switching microphone")
        pump(0.4)
        check(now == "No microphone", "the fault that is known stays until sound comes")
        w.status("Listening")
        // The speech model is late, so `Ears` does not say that it listens.
        w.status("Starting microphone")
        w.hasProblem("Downloading speech model…")
        pump(0.4)
        check(now == "Downloading speech model…", "a problem comes first")
        w.hasProblem(nil)
        check(now == nil, "it is over, and sound may be there")
        w.status("Listening")
        pump(0.4)
        check(now == nil, "it was")
    }

    // MARK: Robin and its own settings

    private static func messages(_ d: Daemon, _ s: FakeSocket, _ types: String, _ work: () -> Void) -> [[String: Any]] {
        _ = s.take(types)
        work()
        // The socket keeps the order: once the marker is there, so is everything before it.
        d.send(["type": "marker"])
        check(wait { !s.take("marker").isEmpty }, "the test socket answers")
        return s.take(types)
    }

    /// S4
    static func frontAppIsNeverRobin(_ d: Daemon, _ s: FakeSocket) {
        guard let other = NSWorkspace.shared.runningApplications.first(where: { $0.processIdentifier != getpid() && $0.bundleIdentifier != nil }) else { return check(false, "an app runs") }
        let front = FrontApp(daemon: d)
        func activate(_ a: NSRunningApplication) {
            NSWorkspace.shared.notificationCenter.post(name: NSWorkspace.didActivateApplicationNotification, object: nil, userInfo: [NSWorkspace.applicationUserInfoKey: a])
        }
        check(messages(d, s, "front_app") { front.report(.current) }.isEmpty, "Robin is no app in front")
        check(messages(d, s, "front_app") { activate(other) }.map { $0["bundle_id"] as? String } == [other.bundleIdentifier], "another one is")
        check(messages(d, s, "front_app") { activate(.current) }.isEmpty, "and stays it when Settings comes to the front")
        check(messages(d, s, "front_app") { front.report(.current) }.map { $0["bundle_id"] as? String } == [other.bundleIdentifier], "also for a robind that just started")
    }

    /// V11. rules.md may have an app under any of its names, and robind reads that file: it gets every name each time.
    static func everyNameGoesToRobind(_ d: Daemon, _ s: FakeSocket) {
        guard let app = NSWorkspace.shared.runningApplications.first(where: { $0.processIdentifier != getpid() && $0.bundleURL?.pathExtension == "app" && !($0.localizedName ?? "").isEmpty }) else { return check(false, "an app runs") }
        let front = FrontApp(daemon: d), runs = plainName(app.localizedName ?? "")
        let m = messages(d, s, "front_app") { front.report(app) }
        check(m.map { $0["name"] as? String } == [runs] && m.map { $0["names"] as? [String] } == [AppNames(app).all] && AppNames(app).all.first == runs, "the app in front")
        // No such picture: the answer comes without one.
        let look = ScreenLook(daemon: d, fixedImage: "/none")
        look.names = { _ in AppNames(name: "zqterm2", file: "zqterm") }
        let seen = messages(d, s, "screen") { look.capture(id: "zq") }
        check(seen.map { $0["front_app"] as? String } == ["zqterm2"] && seen.map { $0["names"] as? [String] } == [["zqterm2", "zqterm"]], "a look")

        let w = NotificationWatcher(daemon: d)
        w.running = { [AppNames(name: "zqterm2", file: "zqterm")] }
        w.start()
        let sent = messages(d, s, "notification") { w.deliver(["zqterm", "zqplain", ""].map { Banner(app: $0, title: "zqname", body: "") }) }
        check(sent.map { $0["app"] as? String } == ["zqterm", "zqplain", ""], "a banner by the name it shows")
        check(sent.map { $0["names"] as? [String] } == [["zqterm", "zqterm2"], ["zqplain"], []], "and the others of an app that runs")
        w.stop()
    }

    /// V33
    static func aCommandThatIsLost(_ connected: Daemon) {
        func say(_ d: Daemon, _ text: String, final: Bool = true) { d.send(["type": "transcript", "utterance": 1, "text": text, "final": final]) }
        let away = Daemon()
        say(away, "Robin, open zqspoken", final: false)
        say(away, "I saw a robin, zqspoken")
        away.send(["type": "front_app", "name": "Robin"])
        check(!away.takeLostCommand(), "talk in the room is not for Robin")
        say(away, "Okay. Robin, open zqspoken")
        check(away.takeLostCommand() && !away.takeLostCommand(), "a command that robind did not get, told once")
        say(connected, "Robin, open zqspoken")
        pump(0.1)
        check(!connected.takeLostCommand(), "one that it got")
    }

    static func stoppedNotifications(_ d: Daemon, _ s: FakeSocket) {
        let w = NotificationWatcher(daemon: d), b = [Banner(app: "\u{200E}Mail", title: "zqname", body: "")]
        w.start()
        check(messages(d, s, "notification") { w.deliver(b) }.map { $0["app"] as? String } == ["Mail"], "a banner, with the name that a rule has")
        w.stop()
        check(messages(d, s, "notification") { w.deliver([Banner(app: "Mail", title: "other", body: "")]) }.isEmpty, "one that was being read at the stop is not sent")
        w.start()
        check(messages(d, s, "notification") { w.deliver(b) }.count == 1, "nothing is kept from before the stop")
        w.stop()
    }

    /// W10. No action here could do anything if it were not refused: no text, no such key, no point, no such element.
    static func robinsHandsStayOffItsOwnSettings(_ d: Daemon, _ s: FakeSocket) {
        let hands = Hands(daemon: d, actions: Actions(daemon: d))
        func error(_ action: [String: Any]) -> String? {
            _ = s.take("act_result")
            hands.handle(["type": "act", "id": "1", "action": action])
            var r: [[String: Any]] = []
            check(wait { r = s.take("act_result"); return !r.isEmpty }, "an answer")
            return r.first?["error"] as? String
        }
        let kinds = ["type", "key", "click", "scroll", "press", "focus", "set_value"]
        let own = "Robin's own settings are in front"
        hands.frontPid = { getpid() }
        for k in kinds { check(error(["kind": k, "text": "", "keys": "none", "dir": "none"]) == own, "\(k) with Robin in front") }
        check(error(["kind": "wait", "ms": 1.0]) == nil, "a wait changes nothing")
        hands.frontPid = { 1 }
        for k in kinds where k != "type" { check(error(["kind": k, "keys": "none", "dir": "none"]) != own, "\(k) with another app in front") }
        var walk = AXWalk()
        walk.rows = [ListedElement(el: AXUIElementCreateApplication(getpid()), role: "AXButton")]
        let snapshot = ElementStore.shared.replace(walk).snapshot
        for k in ["press", "focus", "set_value", "click", "scroll"] { check(error(["kind": k, "el": "e1", "snapshot": snapshot, "dir": "none"]) == own, "\(k) on a control of Robin's") }
    }

    /// No key reaches the Mac: the events end in `typed`.
    static func typingThatSettingsCutOffSaysSo(_ d: Daemon) {
        let hands = Hands(daemon: d, actions: Actions(daemon: d))
        (hands.ax, hands.windows, hands.secureInput) = (FakeScreen(), { [] }, { false })
        var typed = ""
        hands.post = { ev in
            guard ev.type == .keyDown else { return }
            var n = 0, chars = [UniChar](repeating: 0, count: 32)
            ev.keyboardGetUnicodeString(maxStringLength: 32, actualStringLength: &n, unicodeString: &chars)
            typed += String(utf16CodeUnits: chars, count: n)
        }
        func error() -> String? {
            typed = ""
            var done = false, said: String?
            Task { @MainActor in
                do { try await hands.typeText("The first part. The second part.") } catch { said = (error as? HErr)?.msg }
                done = true
            }
            check(wait { done }, "typing ends")
            return said
        }
        hands.frontPid = { 1 }
        check(error() == nil && typed == "The first part. The second part.", "all of it")
        hands.frontPid = { typed.isEmpty ? 1 : getpid() }
        check(error() == "the app did not answer: it may have part of the text" && typed == "The first part. ", "Settings came to the front halfway")
        hands.frontPid = { typed.isEmpty ? 1 : 2 }
        check(error() == "the app did not answer: it may have part of the text" && typed == "The first part. ", "another app came to the front halfway")
        hands.frontPid = { getpid() }
        check(error() == "Robin's own settings are in front" && typed.isEmpty, "nothing was typed")
    }

    /// Runs one act and gives its error. "none": it went well.
    private static func outcome(_ hands: Hands, _ s: FakeSocket, _ action: [String: Any], snapshot: String = "", exclude: [String] = [], then: () -> Void = {}) -> String {
        _ = s.take("act_result")
        hands.handle(["type": "act", "id": "1", "action": action, "snapshot": snapshot, "exclude": exclude])
        then()
        var r: [[String: Any]] = []
        check(wait { r = s.take("act_result"); return !r.isEmpty }, "an answer")
        return r.first?["ok"] as? Bool == true ? "none" : r.first?["error"] as? String ?? ""
    }

    /// The real action handler replies on the test socket. Its screen and event targets belong to the test.
    private static func testHands(_ d: Daemon, _ screen: FakeScreen) -> Hands {
        let hands = Hands(daemon: d, actions: Actions(daemon: d))
        hands.ax = screen
        hands.quickAX = screen
        hands.frontPid = { 1 }
        hands.frontApp = { "com.example.test" }
        hands.windows = { [] }
        hands.displays = { [CGRect(x: 0, y: 0, width: 1024, height: 768)] }
        hands.pointer = { CGPoint(x: 5, y: 5) }
        hands.ownsPoint = { _ in false }
        hands.trusted = { true }
        hands.secureInput = { false }
        hands.owner = { _ in [] }
        hands.browser = { _ in [] }
        hands.actions.opener.open = { _ in check(false, "a test must never open a link or a file"); return false }
        hands.post = { screen.take($0) }
        hands.ring = { _ in }
        return hands
    }

    /// The elements are of processes that do not exist, and no event reaches the Mac.
    static func actionsLandOnlyWhereTheyWereJudged(_ d: Daemon, _ s: FakeSocket) {
        let screen = FakeScreen()
        let hands = testHands(d, screen)
        let frame = CGRect(x: 0, y: 0, width: 100, height: 24)
        let button = screen.add("AXButton", "Continue", frame, of: 1)
        let other = screen.add("AXButton", "Cancel", frame, of: 1)
        var walk = AXWalk()
        walk.pid = 1
        walk.rows = [ListedElement(el: button, role: "AXButton", label: "Continue", frame: frame)]
        var snapshot = ElementStore.shared.replace(walk).snapshot
        var events: [CGEventType] = [], now: String? = "Continue", there = button, front: pid_t = 1
        hands.post = { events.append($0.type) }
        hands.hit = { _ in there }
        hands.label = { _ in now }
        hands.frontPid = { front }
        func error(_ a: [String: Any]) -> String { events = []; return outcome(hands, s, a, snapshot: snapshot) }
        let press: [String: Any] = ["kind": "press", "el": "e1"], byPoint: [String: Any] = ["kind": "click", "x": 5.0, "y": 5.0, "under": "e1"]
        let click: [String: Any] = ["kind": "click", "x": 5.0, "y": 5.0, "el": "e1"], key: [String: Any] = ["kind": "key", "keys": "cmd+b"]

        for a in [click, byPoint] { check(error(a) == "none" && events == [.mouseMoved, .leftMouseDown, .leftMouseUp], "the control that was judged is clicked") }
        check(error(press) == "none" && screen.pressed == ["Continue"], "the same button was pressed once")
        now = "Place order"
        for a in [press, click, byPoint] { check(error(a) == "the control changed" && events.isEmpty, "the page gave the button another label") }
        now = nil
        for a in [press, click, byPoint] { check(error(a) == "element is gone or its app did not respond" && events.isEmpty, "nobody can say what the button is now") }
        now = "Continue"
        there = other
        for a in [click, byPoint] { check(error(a) == "a different element is at that point" && events.isEmpty, "another control moved under the point") }
        there = button
        check(error(key) == "none" && events == [.keyDown, .keyUp], "a key for the app in front")
        front = 2
        for a in [key, click, byPoint, ["kind": "type", "text": "a"]] { check(error(a) == "another app is in front" && events.isEmpty, "another app came to the front") }

        // A key that presses the focused button, and typing, go to the control robind saw with the focus.
        front = 1
        var hasFocus = true
        hands.focused = { _ in hasFocus }
        let into: [[String: Any]] = [["kind": "key", "keys": "space", "into": "e1"], ["kind": "type", "text": "a", "into": "e1"]]
        for a in into { check(error(a) == "none" && events == [.keyDown, .keyUp], "it still has the focus") }
        now = "Place order"
        for a in into { check(error(a) == "the control changed" && events.isEmpty, "the page gave the focused button another label") }
        now = "Continue"
        hasFocus = false
        for a in into { check(error(a) == "another control has the focus" && events.isEmpty, "the page moved the focus") }

        // The same for a field that the list lacks. It need not say itself that it has the focus.
        front = FakeScreen.app
        let display = CGRect(x: 0, y: 0, width: 800, height: 500)
        let window = screen.add("AXWindow", "Page", display)
        screen.link(screen.app(front), kAXFocusedWindowAttribute, window)
        let tiny = screen.add("AXTextArea", "Message", CGRect(x: 1, y: 1, width: 1, height: 1), in: window)
        screen.focus = tiny
        hands.label = nil
        func unlistedLook() -> AXWalk {
            AXSnapshot.walk(display: display, pid: front, reach: .task, ax: screen, trusted: true, windows: { [] }, clock: { 0 })
        }
        let fieldWalk = unlistedLook()
        check(fieldWalk.focusedRole == "AXTextArea" && fieldWalk.rows.isEmpty, "robind gets only its role")
        let unlisted = ElementStore.shared.replace(fieldWalk).snapshot
        let toField: [[String: Any]] = [["kind": "key", "keys": "delete", "into": "focus"], ["kind": "type", "text": "a", "into": "focus"]]
        func toFieldError(_ a: [String: Any]) -> String { events = []; return outcome(hands, s, a, snapshot: unlisted) }
        for a in toField { check(toFieldError(a) == "none" && events == [.keyDown, .keyUp], "the field still has the focus") }
        for gone in [button, nil] {
            screen.focus = gone
            for a in toField { check(toFieldError(a) == "another control has the focus" && events.isEmpty, "the page moved the focus off the field") }
        }
        screen.focus = tiny
        check(toFieldError(["kind": "press", "el": "focus"]) == "unknown element" && screen.pressed == ["Continue"], "the hidden field is not a button")
        screen.change(tiny) { $0.title = "Search" }
        for a in toField { check(toFieldError(a) == "the control changed" && events.isEmpty, "the page made another field of it") }
        screen.change(tiny) { $0.title = "Message"; $0.subrole = "AXSecureTextField" }
        for a in toField { check(toFieldError(a) == "the control changed" && events.isEmpty, "the same field now hides passwords") }
        check(unlistedLook().focusedRole == "AXSecureTextField", "a password field")
        front = 1
        hands.label = { _ in now }

        check(AXSnapshot.sameLabel("Pause, 0:42", "Pause, 0:43") && AXSnapshot.sameLabel("1:59:59 left", "2:00 left"), "a clock in a label runs on")
        check(!AXSnapshot.sameLabel("Pay 5 euros", "Pay 500 euros"), "an amount does not")

        walk.rows[0].label = ""
        snapshot = ElementStore.shared.replace(walk).snapshot
        now = "Place order"
        for a in [press, click, byPoint] {
            check(error(a) == "the control changed" && events.isEmpty && screen.pressed == ["Continue"], "a previously unnamed button acquired a consequential label")
        }
    }

    static func aWindowThatWasNotReadInFullSaysSo() {
        // The last group contains a button and a second group with the question it answers.
        func walk(depth: Int, groupY: CGFloat = 60, extra: Int = 0) -> AXWalk {
            let screen = FakeScreen()
            let display = CGRect(x: 0, y: 0, width: 1000, height: 1000)
            let window = screen.add("AXWindow", "Page", display)
            screen.link(screen.app(FakeScreen.app), kAXFocusedWindowAttribute, window)
            var parent = window
            for _ in 0..<depth { parent = screen.add("AXGroup", in: parent) }
            screen.add("AXButton", "OK", in: parent)
            let area = CGRect(x: 100, y: groupY, width: 200, height: 20)
            let group = screen.add("AXGroup", nil, area, in: parent)
            screen.add("AXStaticText", value: "Delete this repository?", area, in: group)
            for _ in 0..<extra { screen.add("AXGroup", in: parent) }
            return AXSnapshot.walk(display: display, pid: FakeScreen.app, reach: .task, ax: screen,
                                   trusted: true, windows: { [] }, clock: { 0 })
        }
        let limit = AXSnapshot.maxDepth
        let whole = walk(depth: limit - 2), deep = walk(depth: limit - 1)
        check(!whole.cut && whole.rows.map(\.label) == ["OK", "Delete this repository?"], "all of it is there")
        check(deep.cut && deep.rows.map(\.label) == ["OK"], "the question beside the button is nested too deep")
        check(!walk(depth: limit - 1, groupY: 700).cut, "what is missing is far from any button")
        check(!walk(depth: limit - 2, extra: 498).cut, "all 500 children fit")
        check(walk(depth: limit - 2, extra: 499).cut, "more children than are read")
    }

    static func nothingHappensInAnIgnoredApp(_ d: Daemon, _ s: FakeSocket) {
        let screen = FakeScreen()
        let hands = testHands(d, screen)
        screen.add("AXButton", "Continue", CGRect(x: 0, y: 0, width: 100, height: 24), of: 2)
        var events = 0
        hands.post = { _ in events += 1 }
        // Its window lies beside the one in front.
        hands.owner = { $0 == nil ? ["Safari"] : ["1Password 8", "1Password"] }
        let scroll: [String: Any] = ["kind": "scroll", "dir": "down"], click: [String: Any] = ["kind": "click", "x": 5.0, "y": 5.0], key: [String: Any] = ["kind": "key", "keys": "cmd+b"]
        for a in [scroll, click] { check(outcome(hands, s, a, exclude: ["1Password"]) == "ignored app" && events == 0, "the window at the point is an ignored app's") }
        check(outcome(hands, s, key, exclude: ["1Password"]) == "none" && events == 2, "the app in front is another one")
        check(outcome(hands, s, scroll, exclude: ["Mail"]) == "none" && events == 3, "a window of an app that is not on the list")
        check(outcome(hands, s, key, exclude: ["Safari"]) == "ignored app" && events == 3, "the app in front is ignored")
        // An ignored destination is refused before Robin might ask to open an HTTP page.
        hands.browser = { _ in ["Google Chrome"] }
        let page: [String: Any] = ["kind": "open_url", "url": "http://example.com"]
        check(outcome(hands, s, page, exclude: ["Google Chrome"]) == "ignored app" && outcome(hands, s, page, exclude: ["Mail"]) == "needs_ok", "a page would open in an ignored browser")
    }

    static func whatStillWaitsStopsWithTheTask(_ d: Daemon, _ s: FakeSocket) {
        let hands = testHands(d, FakeScreen())
        // The step waits for the browser's extension, which is not there.
        setenv("ROBIN_BROWSER_SOCK", dir.appendingPathComponent("b.sock").path, 1)
        check(outcome(hands, s, ["kind": "skill", "name": "browser.tabs"]) { hands.cancel("1") } == "stopped", "a step that waits for the browser")

        // The app was busy: the step and the stop both waited for it.
        let button = AXUIElementCreateApplication(9_999_991)
        var events = 0
        hands.post = { _ in events += 1 }
        hands.trusted = { true }
        hands.owner = { _ in [] }
        hands.hit = { _ in button }
        hands.frontPid = { 1 }
        for a: [String: Any] in [["kind": "click", "x": 5.0, "y": 5.0], ["kind": "key", "keys": "cmd+return"], ["kind": "open_url", "url": "http://example.com"]] {
            check(outcome(hands, s, a) { hands.cancel("1") } == "stopped" && events == 0, "a step that has not begun")
        }

        var typed = 0, done = false, said: String?
        let typing = ActStop()
        hands.frontPid = { 1 }
        hands.post = { ev in if ev.type == .keyDown { typed += 1; typing.set() } }
        Task { @MainActor in
            do { try await hands.typeText("The first part. The second part.", typing) } catch { said = (error as? HErr)?.msg }
            done = true
        }
        check(wait { done } && typed == 1 && said == "the app did not answer: it may have part of the text", "the rest of a text")

        var answers: [String] = []
        let second = ActStop()
        func script(_ text: String, _ stop: ActStop) {
            AppleScriptCall.run("on go()\n\(text)\nend go", handler: "go", [], notAllowed: "", stop) { r in
                switch r { case .success(let v): answers.append(v.stringValue ?? ""); case .failure(let e): answers.append(e.message) }
            }
        }
        script("delay 0.3\nreturn \"first\"", ActStop())
        script("return \"second\"", second)
        second.set()
        check(wait { answers.count == 2 } && answers == ["first", "stopped"], "a script behind a slow one")

        final class Moves: @unchecked Sendable { var paths: [String] = [], onMain = false }
        let moves = Moves(), trash = ActStop()
        var result: (Bool, String?, [String: [String]]?)?
        Skills.trash(["/a", "/b", "/c"], trash, refusal: { _ in nil }, move: { p in
            moves.paths.append(p)
            moves.onMain = moves.onMain || Thread.isMainThread
            if p == "/b" { trash.set() }
        }) { result = ($0, $1, $2 as? [String: [String]]) }
        check(wait { result != nil } && moves.paths == ["/a", "/b"] && !moves.onMain, "the files after the stop stay, and the cards do not freeze")
        check(result?.0 == false && result?.1 == "moved 2 of 3 to the Trash" && result?.2 == ["trashed": ["/a", "/b"], "failed": ["/c"]], "it says what is done")
        // One path that must stay stops the whole step before anything moves. The move is a stand-in here.
        var refused: String?
        Skills.trash(["/a", "/System/Library"], ActStop(), move: { moves.paths.append($0) }) { _, e, _ in refused = e }
        check(wait { refused != nil } && refused == "no such file or folder" && moves.paths == ["/a", "/b"], "nothing moves when one path is refused")
    }

    /// W9 and S3. The panels stay off the screen, and no key of the real keyboard counts.
    static func keysInSettings(_ d: Daemon, _ s: FakeSocket) {
        let off: @convention(block) (AnyObject) -> Void = { _ in }
        method_setImplementation(class_getInstanceMethod(NSWindow.self, #selector(NSWindow.orderFrontRegardless))!, imp_implementationWithBlock(off))
        let global: @convention(block) (AnyObject, UInt64, AnyObject) -> Any? = { _, _, _ in NSEvent.addLocalMonitorForEvents(matching: .tabletPoint) { $0 } }
        method_setImplementation(class_getClassMethod(NSEvent.self, #selector(NSEvent.addGlobalMonitorForEvents(matching:handler:)))!, imp_implementationWithBlock(global))

        func window(_ style: NSWindow.StyleMask) -> NSWindow { NSWindow(contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: style, backing: .buffered, defer: false) }
        let settings = window([.titled, .closable]), panel = window(.borderless), popover = window(.borderless)
        let own = makePanel(panel.frame, level: .normal, keyboard: true)
        settings.addChildWindow(popover, ordered: .above)
        settings.orderOut(nil)
        func event(_ code: UInt16, _ w: NSWindow) -> NSEvent {
            NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: w.windowNumber, context: nil,
                             characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: code)!
        }
        check(event(36, settings).window === settings && !settings.isVisible, "an event of a window that is not on the screen")
        let card = ChoiceCard(daemon: d), input = UserInputMonitor(daemon: d)
        func press(_ code: UInt16, _ w: NSWindow) -> [[String: Any]] {
            messages(d, s, "choice") { NSApplication.shared.postEvent(event(code, w), atStart: true); _ = NSApp.nextEvent(matching: .keyDown, until: Date().addingTimeInterval(1), inMode: .default, dequeue: true).map(NSApp.sendEvent) }
        }
        for (code, ok) in [(UInt16(36), true), (53, false)] {
            card.show(id: "p\(code)", text: "zqrule", yes: "Send", no: "Cancel", ttlMs: 60_000)
            pump(1.1)
            for w in [settings, popover] { check(press(code, w).isEmpty && card.isUp("p\(code)"), "key \(code) in Settings answers no card") }
            check(messages(d, s, "user_input") { input.own(event(53, settings)) }.map { $0["kind"] as? String } == ["key"], "Esc in Settings is only a key while a card waits")
            check(messages(d, s, "user_input") { input.own(event(53, panel)) }.map { $0["kind"] as? String } == ["esc"], "and Esc elsewhere")
            if ok { check(press(code, panel).isEmpty && card.isUp("p\(code)"), "Return in another window answers no card") }
            check(press(code, ok ? own : panel).map { $0["ok"] as? Bool } == [ok], "Return on the card approves, Esc in another window refuses")
            pump(0.15)
        }
        check(messages(d, s, "user_input") { input.own(event(53, settings)) }.map { $0["kind"] as? String } == ["esc"], "Esc in Settings stops a task when no card waits")
        let typed = messages(d, s, "user_input") { input.own(event(0, settings)) }
        check(typed.count == 1 && Set(typed[0].keys) == ["type", "kind", "t"] && typed[0]["kind"] as? String == "key", "a key in Settings is a sign of the user, without what it was")
        pump(0.15)   // a key soon after another is not reported anyway
        check(messages(d, s, "user_input") { input.own(event(0, panel)) }.isEmpty, "a key in an answer field is not reported")
        let click = NSEvent.mouseEvent(with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: settings.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        check(messages(d, s, "user_input") { input.own(click) }.map { $0["kind"] as? String } == ["click"], "so is a click")
    }

    // MARK: robind

    /// W11
    static func restarts() {
        let robind = programs.appendingPathComponent("robind"), d = folder("w11")
        try? FileManager.default.removeItem(at: robind)
        try! FileManager.default.copyItem(at: Bundle.main.executableURL!, to: robind)
        setenv("ROBIN_SOCKET", d.appendingPathComponent("r.sock").path, 1)
        let starts = d.appendingPathComponent("starts"), crash = d.appendingPathComponent("crash")
        func pids() -> [pid_t] { (bytes(starts) ?? "").split(separator: "\n").compactMap { pid_t($0) } }
        func alive() -> [pid_t] { pids().filter { kill($0, 0) == 0 } }
        let daemon = Daemon()
        var up = 0, down = 0, stuck = 0, done: [Bool] = []
        daemon.onConnect = { up += 1 }
        daemon.onDisconnect = { down += 1 }
        daemon.onStuck = { _ in stuck += 1 }
        daemon.restartHelper { done.append($0) }
        check(wait { done == [false] }, "nothing to restart before the start")
        daemon.start(spawn: true)
        check(wait { up == 1 }, "robind starts")
        // More than the 3 failures in a row that mean a minute's wait.
        for i in 1...5 {
            done = []
            daemon.restartHelper { done.append($0) }
            check(wait { !done.isEmpty } && done == [true] && pids().count == i + 1, "restart \(i) starts one robind")
            check(alive() == pids().suffix(1), "and only that one runs")
        }
        // The app can also reach the old one for a moment while that ends, so there may be more of both.
        check(up >= 6 && down == up - 1 && stuck == 0, "each restart is a disconnect and a connect, and no failure")
        done = []
        daemon.restartHelper { done.append($0) }
        daemon.restartHelper { done.append($0) }
        check(wait { done.count == 2 } && done == [true, true] && alive().count == 1, "two at once end with one robind")

        put("", crash)
        let before = pids().count, at = Date()
        if let p = alive().first { kill(p, SIGKILL) }
        check(wait { pids().count == before + 1 } && Date().timeIntervalSince(at) >= 1, "a crash is a failure: the next start waits")
        check(wait { stuck == 1 }, "and after some more Robin says so")
        done = []
        daemon.restartHelper(timeout: 1) { done.append($0) }
        check(wait { !done.isEmpty } && done == [false], "a restart that does not help says so")
        unlink(crash.path)
        done = []
        daemon.restartHelper { done.append($0) }
        check(wait { !done.isEmpty } && done == [true], "it does not wait out the minute")
        daemon.shutdown()
        check(alive().isEmpty, "none is left")
    }
}
