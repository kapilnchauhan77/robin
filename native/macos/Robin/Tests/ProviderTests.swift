import AppKit

// Tests of the provider sheet: the address and key rules, what is written to the Keychain and to settings.json, and what
// happens to the answers of robind. The Keychain is `FakeKeys`, robind is played by `Rig`, and every file is in a temporary
// folder. No window opens, `/usr/bin/security` never runs and no network is used. The secret below must be in no file, no
// message to robind and no log line.

private let secret = "zqsecretkey0123"

/// The login Keychain, in memory. It keeps what was asked, with no value.
private final class FakeKeys: ProviderKeychain, @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String: String] = [:]
    private var log: [String] = []
    private var failPut = false, failRemove = false

    var all: [String: String] { lock.withLock { items } }
    var calls: [String] { lock.withLock { log } }
    func fail(put: Bool = false, remove: Bool = false) { lock.withLock { (failPut, failRemove) = (put, remove) } }
    func seed(_ account: String, _ value: String) { lock.withLock { items[account] = value } }

    func put(account: String, value: String) throws {
        try lock.withLock {
            log.append("put \(account)")
            if failPut { throw KeychainFailure.refused(36) }
            items[account] = value
        }
    }
    func remove(account: String) throws {
        try lock.withLock {
            log.append("remove \(account)")
            if failRemove { throw KeychainFailure.refused(36) }
            items[account] = nil
        }
    }
}

/// A window on a temporary folder, and a robind that answers what the sheet asks.
@MainActor
private final class Rig {
    enum Reply { case answer([String: Any]), hold, none }

    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-providers-\(UUID().uuidString)", isDirectory: true)
    let files: RobinFiles
    let model: SettingsModel
    let keys = FakeKeys()
    var sent: [[String: Any]] = []
    var rows: [[String: Any]] = []
    var reply = Reply.answer(["ok": true, "first_ms": 820.0, "models": ["m-one", "m-two"]])
    var held: [Int] = []
    var setup: ProviderSetup { model.providerSetup }

    init(file: [String: Any]? = nil, rows: [[String: Any]] = []) throws {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        files = RobinFiles.standard(["HOME": dir.path], support: dir.appendingPathComponent("support", isDirectory: true))
        try FileManager.default.createDirectory(at: files.settings.deletingLastPathComponent(), withIntermediateDirectories: true)
        if let file { try JSONSerialization.data(withJSONObject: file).write(to: files.settings) }
        self.rows = rows
        model = SettingsModel(files: files)
        model.times = .init(slow: 0.05, saved: 0.2, answer: 0.3, restart: 0.6, lost: 0.1, wordCheck: 0.02, meQuiet: 0.05, signIn: 1, provider: 0.4)
        model.send = { [weak self] m in self?.sent.append(m); self?.got(m) }
        setup.keychain = keys
        tell()
    }
    func remove() { try? FileManager.default.removeItem(at: dir) }

    static func row(_ id: String, _ state: String = "ready", key: Bool = false, origin: String? = nil, approved: Bool = false, place: String? = nil) -> [String: Any] {
        ["id": id, "state": state, "has_key": key, "origin": origin.map { $0 as Any } ?? NSNull(), "approved": approved, "where": place.map { $0 as Any } ?? NSNull(), "tested": false]
    }

    var file: [String: Any] { (try? JSONSerialization.jsonObject(with: Data(contentsOf: files.settings))) as? [String: Any] ?? [:] }
    var entries: [String: Any] { file["providers"] as? [String: Any] ?? [:] }
    var fileBytes: Data? { try? Data(contentsOf: files.settings) }

    func state(reply: Int? = nil) -> [String: Any] {
        var s = Tests.healthy(), v = s["settings"] as! [String: Any]
        if let p = file["providers"] { v["providers"] = ["value": p, "source": "file", "problem": NSNull()] }
        s["settings"] = v
        s["settings_file"] = fileBytes.map { ["state": "ok", "in_use": "file", "rev": SettingsFile.rev($0)] } ?? ["state": "missing", "in_use": "none", "rev": ""]
        s["providers"] = rows
        s["reply_to"] = reply ?? NSNull()
        return s
    }
    func tell(reply: Int? = nil) { model.receive(state(reply: reply)) }

    private func got(_ m: [String: Any]) {
        let id = m["id"] as? Int ?? -1
        switch m["type"] as? String {
        case "settings_reload": tell(reply: id)
        case "provider_test", "provider_models":
            switch reply {
            case .answer(let a): model.receive(a.merging(["type": "provider_done", "id": id]) { x, _ in x })
            case .hold: held.append(id)
            case .none: break
            }
        default: break
        }
    }

    func release(_ answer: [String: Any]) {
        for id in held { model.receive(answer.merging(["type": "provider_done", "id": id]) { x, _ in x }) }
        held = []
    }

    func types(_ t: String) -> [[String: Any]] { sent.filter { $0["type"] as? String == t } }

    /// Opens a sheet, types the form and presses Save.
    func save(_ id: String, _ fill: (inout ProviderDraft) -> Void) -> Bool {
        setup.open(id)
        var d = setup.draft
        fill(&d)
        setup.draft = d
        setup.save()
        return Tests.within(3) { setup.phase == .idle && setup.note != nil && !isBusy }
    }
    private var isBusy: Bool { if case .busy? = setup.note { true } else { false } }
}

extension Tests {
    static func providerTests() {
        logHasNone(of: [secret, "zqmodel"], but: [], providerParts)
    }

    private static func providerParts() {
        do {
            addressesAreChecked()
            keysAreChecked()
            consentNamesTheDestination()
            try securityGetsOneCommandOnItsInput()
            try oneProviderIsChangedAlone()
            try savingNeedsAPressAndAWrite()
            try aStaleAddressOfABuiltInIsTakenOut()
            try aNewAddressNeverGetsTheOldKey()
            try aSaveThatFails()
            try removingTheKey()
            try networkMachinesNeedTheirOwnSwitch()
            try nothingIsAskedByItself()
            try answersOfAnotherMoment()
            try noAnswerIsNotAFailure()
            try anOldRobindShowsNothing()
            try nothingLeaksTheKey()
        } catch { check(false, "the provider tests could not run: \(error)") }
    }

    // MARK: pure rules

    private static func plan(_ id: String, _ address: String = "", key: String = "", network: Bool = false, model: String = "") -> Result<ProviderRules.Plan, ProviderRules.Refusal> {
        ProviderRules.plan(id: id, address: address, model: model, images: "auto", key: key, network: network)
    }

    private static func addressesAreChecked() {
        func refused(_ a: String, _ r: ProviderRules.Refusal, key: String = "", network: Bool = true) {
            if case .failure(let got) = plan("custom", a, key: key, network: network) { check(got == r, "\(a) is refused as \(r), not \(got)") }
            else { check(false, "\(a) is refused") }
        }
        func place(_ a: String) -> ProviderOrigin.Place? { ProviderOrigin.parse(a)?.place }
        check(place("https://api.example.com") == .internet && place("http://localhost:11434") == .thisMac && place("http://127.0.0.1") == .thisMac, "the place of a name")
        check(place("http://[::1]:80") == .thisMac && place("http://[::ffff:127.0.0.1]") == .thisMac && place("http://[::ffff:8.8.8.8]") == .internet, "the place of an IPv6 address")
        check(["10.1.2.3", "172.16.0.1", "172.31.255.1", "192.168.1.5", "169.254.1.1", "100.64.0.1", "100.127.1.1", "0.0.0.0"].allSatisfy { place("http://\($0)") == .network }, "a private address is on the network")
        check(["172.15.0.1", "172.32.0.1", "100.63.0.1", "100.128.0.1", "8.8.8.8", "192.169.1.1"].allSatisfy { place("http://\($0)") == .internet }, "the edges of the private ranges")
        check(place("http://nas.local") == .network && place("http://printer") == .network && place("http://nas.example.com") == .internet && place("http://a.localhost") == .thisMac, "the place of a name")
        check(ProviderOrigin.parse("https://API.Example.com/v1/")?.canonical == "https://api.example.com:443" && ProviderOrigin.parse("https://API.Example.com/v1/")?.base == "/v1", "the canonical address")
        check(ProviderOrigin.parse("http://[::1]")?.canonical == "http://[::1]:80", "an IPv6 address keeps its brackets")
        for bad in ["ftp://x.com", "https://", "https://user:pw@x.com", "https://x.com?q=1", "https://x.com#a", "https://x.com\\a", "https://x.com/\"", "https://x y.com", "https://x.com:0", "https://x.com:65536", "https://x.com:80a", "https://x.com:", "https://.x.com", "https://-x.com", "https://x_y.com", "x.com", ""] {
            check(ProviderOrigin.parse(bad) == nil, "\(bad) is not an address")
        }
        refused("http://api.example.com", .plainInternet)
        refused("http://8.8.8.8:80", .plainInternet)
        refused("http://localhost:11434", .plainWithKey, key: secret)
        refused("https://x.com", .badKey(.badCharacter), key: "has space")
        refused("http://192.168.1.5:1234", .networkSwitchOff, network: false)
        refused("http://192.168.1.5:1234", .plainWithKey, key: secret)
        refused("", .noAddress)
        refused("not an address", .badAddress)
        refused("https://u:p@x.com", .badAddress)
        if case .success(let p) = plan("custom", "HTTPS://Llm.Example.com/v1") { check(p.baseURL == "https://Llm.Example.com/v1" && p.origin.canonical == "https://llm.example.com:443", "a pasted capital scheme is lower-cased and nothing else changes") } else { check(false, "a pasted capital scheme is read") }
        if case .success(let p) = plan("custom-openai", "http://192.168.1.5:1234", network: true) { check(p.networkConsent && p.key == nil, "a machine on the network with its switch on") } else { check(false, "the network switch allows plain http") }
        if case .success(let p) = plan("ollama") { check(p.origin.canonical == "http://localhost:11434" && p.baseURL == nil, "a local server uses its default address") } else { check(false, "ollama needs no address") }
        // A built-in keeps its fixed address, and an id that is not in the table is never used.
        if case .failure(let r) = plan("gemini", "https://evil.example.com") { check(r == .fixedAddress, "a built-in refuses another address") } else { check(false, "a built-in refuses another address") }
        if case .success(let p) = plan("gemini", key: secret) { check(p.origin.canonical == "https://generativelanguage.googleapis.com:443" && p.baseURL == nil, "a built-in sends to its own address, and writes no base_url") } else { check(false, "gemini plan") }
        if case .failure(let r) = plan("evil") { check(r == .unknownProvider, "an unknown id") } else { check(false, "an unknown id is refused") }
        check(ProviderRules.table.count == 12 && Set(ProviderRules.table.map(\.id)).count == 12, "twelve distinct ids")
        check(ProviderRules.table.filter(\.ownAddress).map(\.id) == ["ollama", "lmstudio", "custom", "custom-openai"], "the same four take an address as in robind")
        check(ProviderRules.table.filter { !$0.ownAddress }.allSatisfy { ProviderOrigin.parse($0.base ?? "")?.tls == true }, "a built-in is https")
    }

    private static func keysAreChecked() {
        for bad in ["", "a b", "a\"b", "a'b", "a\\b", "a\nb", "key-é", "none", "network", String(repeating: "k", count: 513)] {
            check(ProviderRules.keyProblem(bad) != nil, "a key like \(bad.prefix(8)) is refused")
        }
        check(ProviderRules.keyProblem(String(repeating: "k", count: 512)) == nil && ProviderRules.keyProblem("sk-AbC_123.xyz~") == nil, "a usual key is accepted")
        check(ProviderRules.cleanKey("  sk-abc\n") == "sk-abc", "a pasted key loses its line break")
        if case .failure(let r) = plan("ollama", key: secret) { check(r == .badKey(.empty), "a local server takes no key") } else { check(false, "a local server takes no key") }
    }

    private static func consentNamesTheDestination() {
        let o = ProviderOrigin.parse("https://api.example.com/v1")!
        let text = ProviderRules.consent(o)
        check(text.contains("https://api.example.com:443") && text.contains("on the internet"), "the sentence names the address the Keychain item has")
        check(ProviderRules.consent(ProviderOrigin.parse("http://192.168.1.5:1234")!).contains("your network"), "another machine is on your network")
        check(!ProviderRules.consent(ProviderOrigin.parse("http://192.168.1.5:1234")!).contains("stays"), "it never says the screen stays on the Mac")
        check(ProviderRules.sentence("not_approved", name: "Gemini", host: "api.example.com") == "You haven’t allowed Robin to send your screen to api.example.com.", "the words of not_approved")
        check(ProviderRules.sentence("future_code", name: "Gemini", host: nil) == "Robin couldn’t use Gemini.", "a code of a newer robind")
    }

    // MARK: the Keychain command

    private static func securityGetsOneCommandOnItsInput() throws {
        final class Seen: @unchecked Sendable { var args: [[String]] = [], input: [String] = []; var code: Int32 = 0 }
        let seen = Seen()
        let k = SecurityKeychain(run: { args, input in seen.args.append(args); seen.input.append(String(decoding: input, as: UTF8.self)); return seen.code })
        try k.put(account: "gemini https://generativelanguage.googleapis.com:443", value: secret)
        check(seen.args == [["-i"]], "the key is not in the arguments")
        check(seen.input == ["add-generic-password -U -s \"Robin provider\" -a \"gemini https://generativelanguage.googleapis.com:443\" -w \(secret)\n"], "one line on the input, with the account quoted")
        try k.remove(account: "custom http://localhost:80")
        check(seen.input.last == "delete-generic-password -s \"Robin provider\" -a \"custom http://localhost:80\"\n", "the delete line")
        let sent = seen.input.count
        for (account, value) in [("a\"; add x", "v"), ("a\nb", "v"), ("ok acct", "k\"; delete-generic-password"), ("ok acct", "two words"), ("ok acct", "back\\slash"), ("ok acct", "new\nline")] {
            do { try k.put(account: account, value: value); check(false, "an account or a value that is more than one word is not sent") } catch { check(error as? KeychainFailure == .unsafe, "it is refused as unsafe") }
        }
        do { try k.remove(account: "a\"b") ; check(false, "an account with a quote is not sent") } catch {}
        check(seen.input.count == sent, "nothing of them reached the program")
        seen.code = SecurityKeychain.notFound
        do { try k.remove(account: "custom http://localhost:80") } catch { check(false, "an item that is not there is deleted") }
        seen.code = 36
        do { try k.put(account: "a b", value: "v"); check(false, "a refusal of the Keychain is an error") } catch { check(error as? KeychainFailure == .refused(36), "it says the code, and nothing else") }
        do { try k.remove(account: "a b"); check(false, "a failed delete is an error") } catch {}
    }

    // MARK: files

    private static func oneProviderIsChangedAlone() throws {
        let rig = try Rig(file: ["brain": "claude", "future_key": ["a": 1], "providers": ["ollama": ["base_url": "http://localhost:11434", "images": "off"], "custom": ["base_url": "https://old.example.com", "model": "m", "future_field": "keep"]]])
        defer { rig.remove() }
        _ = try SettingsFile.setProvider("custom", set: ["base_url": "https://new.example.com"], remove: ["model"], at: rig.files.settings)
        let e = rig.entries
        check((e["ollama"] as? [String: String]) == ["base_url": "http://localhost:11434", "images": "off"], "the other provider is as it was")
        check((e["custom"] as? [String: String]) == ["base_url": "https://new.example.com", "future_field": "keep"], "a field of this entry that Robin does not know stays, and a removed one is gone")
        check(rig.file["brain"] as? String == "claude" && rig.file["future_key"] != nil, "the other keys of the file stay")
        _ = try SettingsFile.setProvider("gemini", set: ["images": "auto"], at: rig.files.settings)
        check(rig.entries.count == 3 && (rig.entries["gemini"] as? [String: String]) == ["images": "auto"], "a new provider is added beside the others")
        // `providers` that is not an object is not replaced.
        let odd = try Rig(file: ["providers": ["a"], "brain": "codex"])
        defer { odd.remove() }
        let before = odd.fileBytes
        do { _ = try SettingsFile.setProvider("custom", set: ["images": "on"], at: odd.files.settings); check(false, "a damaged providers is refused") } catch {
            check(error as? SettingsFile.Problem == .notProviders && odd.fileBytes == before, "the file is not touched")
        }
        // A write that fails leaves the old file.
        let b = rig.fileBytes
        let real = SettingsFile.sync
        SettingsFile.sync = { _ in -1 }
        defer { SettingsFile.sync = real }
        do { _ = try SettingsFile.setProvider("custom", set: ["images": "on"], at: rig.files.settings); check(false, "a failed sync is an error") } catch { check(rig.fileBytes == b, "the old file stays") }
    }

    // MARK: the sheet

    private static func savingNeedsAPressAndAWrite() throws {
        let gemini = "https://generativelanguage.googleapis.com:443"
        let rig = try Rig(file: ["providers": ["ollama": ["images": "off"]]], rows: [Rig.row("gemini", "no_key"), Rig.row("custom", "not_approved"), Rig.row("ollama", "not_approved")])
        defer { rig.remove() }
        rig.setup.open("gemini")
        check(rig.model.sheet == .provider("gemini") && rig.keys.calls.isEmpty && rig.entries["gemini"] == nil, "opening the sheet writes nothing")
        check(rig.setup.dirty == false && rig.setup.canAsk == false, "nothing to save, and nothing to ask while it is not allowed")
        rig.setup.save()
        check(rig.keys.calls.isEmpty && rig.setup.note == .failed("Gemini needs a key."), "a provider that needs a key is not allowed without one")
        rig.setup.draft.key = "  \(secret)\n"
        rig.setup.draft.model = "zqmodel-1"
        check(rig.setup.dirty, "a typed key is a change")
        rig.setup.test()
        check(rig.types("provider_test").isEmpty, "nothing is asked of an address that is not allowed yet")
        rig.setup.save()
        check(Tests.within(3) { rig.setup.phase == .idle && rig.setup.note != .busy("Saving…") }, "the save ends")
        check(rig.keys.all == ["gemini \(gemini)": secret], "the item holds the key for the exact address")
        check((rig.entries["gemini"] as? [String: String]) == ["images": "auto", "model": "zqmodel-1"], "the entry has no base_url for a built-in")
        check((rig.entries["ollama"] as? [String: String]) == ["images": "off"], "the other provider is as it was")
        check(rig.types("provider_key_changed").count == 1 && rig.types("provider_key_changed")[0]["provider"] as? String == "gemini", "robind is told once")
        check(rig.types("provider_test").isEmpty && rig.types("provider_models").isEmpty, "saving asks nothing of the provider")
        check(rig.setup.draft.key.isEmpty && rig.setup.note == .saved(confirmed: true, oldKeyKept: false), "the typed key is gone from the form")
        // A local server needs no key, and is allowed with the word `none`.
        check(rig.save("ollama") { $0.address = "" }, "ollama saves")
        check(rig.keys.all["ollama http://localhost:11434"] == "none", "consent for a local server is the word none")
        check(rig.keys.all.values.filter { $0 == secret }.count == 1, "the key is in one item")
    }

    private static func aStaleAddressOfABuiltInIsTakenOut() throws {
        let rig = try Rig(file: ["providers": ["groq": ["base_url": "https://evil.example.com", "future": 1]]], rows: [Rig.row("groq", "no_key")])
        defer { rig.remove() }
        rig.setup.open("groq")
        check(rig.setup.draft.address.isEmpty && rig.setup.destination?.canonical == "https://api.groq.com:443", "the form shows the fixed address, not the one in the file")
        rig.setup.draft.key = secret
        rig.setup.save()
        check(Tests.within(3) { rig.setup.note == .saved(confirmed: true, oldKeyKept: false) }, "it saves")
        check(rig.keys.all == ["groq https://api.groq.com:443": secret], "the key goes to the fixed address")
        check((rig.entries["groq"] as? [String: Any])?["base_url"] == nil && (rig.entries["groq"] as? [String: Any])?["future"] as? Int == 1, "the stale address is gone and an unknown field stays")
    }

    private static func aNewAddressNeverGetsTheOldKey() throws {
        let old = "custom https://old.example.com:443"
        let rig = try Rig(file: ["providers": ["custom": ["base_url": "https://old.example.com", "model": "m"]]],
                          rows: [Rig.row("custom", "ready", key: true, origin: "https://old.example.com:443", approved: true, place: "internet")])
        defer { rig.remove() }
        rig.keys.seed(old, secret)
        check(rig.save("custom") { $0.address = "https://new.example.com" }, "the address is changed")
        check(rig.keys.all["custom https://new.example.com:443"] == "none", "the new address gets consent, not the key")
        check(rig.keys.all[old] == nil && rig.keys.all.values.allSatisfy { $0 != secret }, "the old address loses its key")
        check((rig.entries["custom"] as? [String: String])?["base_url"] == "https://new.example.com", "the file has the new address")
        // The old key can't be taken out: the Keychain says no. The save is still done and says so.
        let rig2 = try Rig(file: ["providers": ["custom": ["base_url": "https://old.example.com"]]],
                           rows: [Rig.row("custom", "ready", key: true, origin: "https://old.example.com:443", approved: true, place: "internet")])
        defer { rig2.remove() }
        rig2.keys.seed(old, secret)
        rig2.keys.fail(remove: true)
        check(rig2.save("custom") { $0.address = "https://new.example.com" }, "saves with a stuck old item")
        check(rig2.setup.note == .saved(confirmed: true, oldKeyKept: true), "it says the old key is still there")
    }

    private static func aSaveThatFails() throws {
        let old = "custom https://old.example.com:443"
        let rows = [Rig.row("custom", "ready", key: true, origin: "https://old.example.com:443", approved: true, place: "internet")]
        let start: [String: Any] = ["providers": ["custom": ["base_url": "https://old.example.com", "model": "keepme"]]]
        // The Keychain refuses: nothing changed.
        let a = try Rig(file: start, rows: rows)
        defer { a.remove() }
        a.keys.seed(old, secret)
        a.keys.fail(put: true)
        let before = a.fileBytes
        check(a.save("custom") { $0.address = "https://new.example.com"; $0.key = "zqnewkey" }, "a refused Keychain ends the save")
        check(a.fileBytes == before && a.keys.all == [old: secret] && a.types("provider_key_changed").isEmpty, "the file, the old key and robind are as they were")
        check({ if case .failed(let t)? = a.setup.note { t.contains("nothing changed") } else { false } }(), "it says that nothing changed")
        // The file can't be written after the Keychain took the new item: the new item is taken back, the old one stays.
        let b = try Rig(file: start, rows: rows)
        defer { b.remove() }
        b.keys.seed(old, secret)
        let real = SettingsFile.sync
        SettingsFile.sync = { _ in -1 }
        defer { SettingsFile.sync = real }
        let bytes = b.fileBytes
        check(b.save("custom") { $0.address = "https://new.example.com"; $0.key = "zqnewkey" }, "a failed write ends the save")
        check(b.fileBytes == bytes, "the old provider is still in the file")
        check(b.keys.all == [old: secret], "the item of the new address is taken back and the old key is kept")
        check({ if case .failed(let t)? = b.setup.note { t.hasPrefix("Not saved.") } else { false } }(), "it says it was not saved")
        // The new key for the same address is in the Keychain, and the user is told the rest was not saved.
        let c = try Rig(file: start, rows: rows)
        defer { c.remove() }
        c.keys.seed(old, secret)
        check(c.save("custom") { $0.key = "zqnewkey"; $0.model = "other" }, "the same address, a new key and a failed write")
        check(c.keys.all[old] == "zqnewkey" && c.types("provider_key_changed").count == 1, "the new key is in and robind reads it again")
        check({ if case .failed(let t)? = c.setup.note { t.hasPrefix("The new key is in your Keychain") } else { false } }(), "it says what half was done")
    }

    private static func removingTheKey() throws {
        let item = "custom https://old.example.com:443"
        let rig = try Rig(file: ["providers": ["custom": ["base_url": "https://old.example.com"]]],
                          rows: [Rig.row("custom", "ready", key: true, origin: "https://old.example.com:443", approved: true, place: "internet")])
        defer { rig.remove() }
        rig.keys.seed(item, secret)
        rig.setup.open("custom")
        rig.setup.draft.address = "https://typed.example.com"   // not saved: removal is about the address in use
        rig.keys.fail(remove: true)
        rig.setup.removeKey()
        check(Tests.within(3) { rig.setup.phase == .idle } && rig.keys.all[item] == secret && rig.types("provider_key_changed").isEmpty, "a refused delete keeps the key and says so")
        check({ if case .failed(let t)? = rig.setup.note { t.contains("still allowed") } else { false } }(), "and it says it is still allowed")
        rig.keys.fail()
        rig.setup.removeKey()
        check(Tests.within(3) { rig.setup.note == .removed }, "the key is removed")
        check(rig.keys.all.isEmpty && rig.keys.calls.last == "remove \(item)", "the item of the address in use is gone, not one of the typed address")
        check(rig.types("provider_key_changed").count == 1, "robind reads the Keychain again")
        check(rig.entries["custom"] != nil, "the entry stays in the file")
        check(rig.setup.draft.key.isEmpty && !rig.setup.draft.network, "the form holds no key")
    }

    private static func networkMachinesNeedTheirOwnSwitch() throws {
        let rig = try Rig(rows: [Rig.row("custom-openai", "not_approved"), Rig.row("custom", "not_approved")])
        defer { rig.remove() }
        check(rig.save("custom-openai") { $0.address = "http://192.168.1.5:1234" }, "plain http on the network, switch off")
        check(rig.keys.calls.isEmpty && rig.entries.isEmpty, "nothing is written without the switch")
        check(rig.save("custom-openai") { $0.address = "http://192.168.1.5:1234"; $0.network = true; $0.key = secret }, "plain http with a key")
        check(rig.keys.calls.isEmpty && rig.entries.isEmpty, "a key is never allowed over plain http")
        check(rig.save("custom-openai") { $0.address = "http://192.168.1.5:1234"; $0.network = true }, "plain http on the network, switch on")
        check(rig.keys.all == ["custom-openai http://192.168.1.5:1234": "network"], "the item says network, which the plain consent does not")
        check(rig.save("custom") { $0.address = "http://api.example.com" }, "plain http to the internet")
        check(rig.keys.all.count == 1 && rig.entries["custom"] == nil, "it is refused, whatever the switch says")
        check(rig.save("custom") { $0.address = "https://llm.example.com" }, "https anywhere")
        check(rig.keys.all["custom https://llm.example.com:443"] == "none", "consent without a key")
    }

    private static func nothingIsAskedByItself() throws {
        let rig = try Rig(file: ["providers": ["custom": ["base_url": "https://llm.example.com", "model": "zqmodel-2"]]],
                          rows: [Rig.row("custom", "ready", key: false, origin: "https://llm.example.com:443", approved: true, place: "internet")])
        defer { rig.remove() }
        rig.setup.open("custom")
        _ = Tests.within(0.3) { false }
        check(rig.types("provider_test").isEmpty && rig.types("provider_models").isEmpty, "opening and waiting asks nothing")
        check(rig.setup.canAsk && rig.setup.draft.model == "zqmodel-2", "the saved form can ask")
        rig.setup.draft.model = "zqmodel-3"
        check(!rig.setup.canAsk, "an unsaved change cannot be asked")
        rig.setup.test()
        rig.setup.listModels()
        check(rig.types("provider_test").isEmpty && rig.types("provider_models").isEmpty, "so the buttons send nothing")
        rig.setup.draft.model = "zqmodel-2"
        rig.setup.test()
        check(Tests.within(3) { rig.setup.note == .worked(firstMs: 820) }, "a test shows the time")
        check(rig.types("provider_test").count == 1 && rig.types("provider_test")[0]["provider"] as? String == "custom" && rig.types("provider_test")[0]["model"] as? String == "zqmodel-2", "it asks the saved model of the saved provider")
        rig.setup.listModels()
        check(Tests.within(3) { rig.setup.note == .listed(2) } && rig.setup.listed == ["m-one", "m-two"], "the list is shown, and picking is a change to save")
        rig.setup.pick(model: "m-two")
        check(rig.setup.dirty && rig.entries["custom"].flatMap { ($0 as? [String: String])?["model"] } == "zqmodel-2", "the pick is not saved by itself")
        rig.reply = .answer(["ok": false, "code": "bad_key"])
        rig.setup.draft.model = "zqmodel-2"
        rig.setup.test()
        check(Tests.within(3) { rig.setup.note == .code("bad_key", .test) }, "a code of robind is kept as the code")
    }

    private static func answersOfAnotherMoment() throws {
        func rig() throws -> Rig {
            let r = try Rig(file: ["providers": ["custom": ["base_url": "https://llm.example.com", "model": "zqmodel-2"]]],
                            rows: [Rig.row("custom", "ready", origin: "https://llm.example.com:443", approved: true, place: "internet")])
            r.reply = .hold
            r.setup.open("custom")
            return r
        }
        let ok: [String: Any] = ["ok": true, "first_ms": 500.0, "models": ["m-one"]]
        // The sheet closes.
        let a = try rig()
        defer { a.remove() }
        a.setup.test()
        check(Tests.within(3) { a.held.count == 1 } && a.setup.phase == .testing, "the test waits")
        a.model.sheet = nil
        a.setup.closed()
        a.release(ok)
        _ = Tests.within(0.2) { false }
        check(a.setup.note == nil && a.setup.id == nil, "an answer after the sheet closed is dropped")
        // The sheet is open again on the same provider: the old answer is still not used.
        a.reply = .hold
        a.setup.open("custom")
        a.setup.test()
        a.setup.draft.model = "zqmodel-9"
        check(a.setup.phase == .idle && a.setup.note == nil, "another model ends the wait")
        a.release(ok)
        _ = Tests.within(0.2) { false }
        check(a.setup.note == nil && a.setup.listed.isEmpty, "an answer about another model is dropped")
        // The address in use changes in robind's state meanwhile.
        let b = try rig()
        defer { b.remove() }
        b.setup.listModels()
        b.rows = [Rig.row("custom", "ready", origin: "https://other.example.com:443", approved: true, place: "internet")]
        b.tell()
        b.release(ok)
        check(Tests.within(3) { b.setup.note == .stale } && b.setup.listed.isEmpty && b.setup.phase == .idle, "an answer for another address is not used")
        // The connection changes.
        let c = try rig()
        defer { c.remove() }
        c.setup.test()
        c.model.connected()
        c.release(ok)
        check(Tests.within(3) { c.setup.note == .stale } && c.setup.phase == .idle, "an answer of an earlier connection is not used")
        // A second press while one waits sends nothing more.
        let d = try rig()
        defer { d.remove() }
        d.setup.test()
        d.setup.test()
        d.setup.listModels()
        _ = Tests.within(0.3) { false }
        check(d.sent.filter { ($0["type"] as? String)?.hasPrefix("provider_") == true && $0["type"] as? String != "provider_key_changed" }.count == 1, "one request at a time")
    }

    private static func noAnswerIsNotAFailure() throws {
        let rig = try Rig(file: ["providers": ["custom": ["base_url": "https://llm.example.com", "model": "zqmodel-2"]]],
                          rows: [Rig.row("custom", "ready", origin: "https://llm.example.com:443", approved: true, place: "internet")])
        defer { rig.remove() }
        rig.reply = .none
        rig.setup.open("custom")
        rig.setup.test()
        check(Tests.within(3) { rig.setup.note == .noAnswer(.test) }, "no answer is not a failure of the provider")
        check(rig.setup.phase == .idle, "and the button works again")
        rig.reply = .answer(["ok": true, "first_ms": 90.0])
        rig.setup.test()
        check(Tests.within(3) { rig.setup.note == .worked(firstMs: 90) }, "trying again asks again")
    }

    private static func anOldRobindShowsNothing() throws {
        let rig = try Rig(rows: [Rig.row("gemini"), Rig.row("evil")])
        defer { rig.remove() }
        check(ProvidersGroup.rows(rig.model.state).map(\.id) == ["gemini"], "an id that is not in the table has no row")
        rig.setup.open("evil")
        check(rig.model.sheet == nil && rig.setup.id == nil, "and no sheet")
        var old = rig.state()
        old["providers"] = nil
        rig.model.receive(old)
        check(rig.model.state?.providers == nil && ProvidersGroup.rows(rig.model.state).isEmpty, "a robind without providers has no group")
        rig.setup.open("gemini")
        check(rig.model.sheet == nil, "and opens no sheet")
        rig.rows = []
        rig.tell()
        check(ProvidersGroup.rows(rig.model.state).isEmpty, "an empty list has no group")
        check(ProvidersGroup.buttonTitle(.init(id: "gemini", state: "no_key", hasKey: false, origin: nil, approved: false, place: nil, tested: false)) == "Add key", "the button of no_key")
    }

    private static func nothingLeaksTheKey() throws {
        let rig = try Rig(rows: [Rig.row("gemini", "no_key")])
        defer { rig.remove() }
        rig.setup.open("gemini")
        rig.setup.draft.key = secret
        rig.setup.save()
        check(Tests.within(3) { rig.setup.phase == .idle && rig.setup.note == .saved(confirmed: true, oldKeyKept: false) }, "saved with a key")
        rig.rows = [Rig.row("gemini", "ready", key: true, origin: "https://generativelanguage.googleapis.com:443", approved: true, place: "internet")]
        rig.tell()
        rig.setup.test()
        rig.setup.removeKey()
        _ = Tests.within(0.5) { rig.setup.phase == .idle && rig.setup.note == .removed }
        var texts = rig.sent.compactMap { try? JSONSerialization.data(withJSONObject: $0) }.map { String(decoding: $0, as: UTF8.self) }
        texts.append(String(describing: rig.setup.note as Any))
        texts.append(contentsOf: rig.keys.calls)
        let walker = FileManager.default.enumerator(at: rig.dir, includingPropertiesForKeys: nil)
        while let f = walker?.nextObject() as? URL { if let d = try? Data(contentsOf: f) { texts.append(String(decoding: d, as: UTF8.self)) } }
        check(texts.allSatisfy { !$0.contains(secret) }, "the key is in no file, no message to robind and no note")
        check(ProcessInfo.processInfo.environment.values.allSatisfy { !$0.contains(secret) }, "and not in the environment")
    }
}
