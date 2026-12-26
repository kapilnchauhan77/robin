import Foundation

// The voice language without a microphone, a model, a download or a window: the table, the choice of the recogniser, the
// controller that the row and `speech` follow (with fake models and a fake recogniser), the words the recogniser expects and
// the voice that says an answer. A temporary table stands in for the checked languages: no language of the shipped one is.

enum LangTests {
    nonisolated(unsafe) static var failed = 0
    static func check(_ ok: Bool, _ what: String, line: Int = #line) {
        if !ok { failed += 1; print("FAILED line \(line): \(what)") }
    }
}

private func check(_ ok: Bool, _ what: String, line: Int = #line) { LangTests.check(ok, what, line: line) }

// MARK: fakes

/// Waits until opened.
private final class Gate: @unchecked Sendable {
    private let lock = NSLock()
    private var open = false
    private var waiting: [CheckedContinuation<Void, Never>] = []
    func wait() async {
        await withCheckedContinuation { c in
            lock.lock()
            if open { lock.unlock(); c.resume() } else { waiting.append(c); lock.unlock() }
        }
    }
    func release() {
        lock.lock(); open = true; let w = waiting; waiting = []; lock.unlock()
        for c in w { c.resume() }
    }
}

/// Apple's models that touch nothing: what is installed is a set, a download is a line in a log.
private final class FakeModels: SpeechModels, @unchecked Sendable {
    struct Failure: Error {}
    private let lock = NSLock()
    private var _installed: Set<String>
    private var _log: [String] = []
    private var _reserved: [String] = []
    var failInstall = false, failProbe = false, installGate: Gate?, reserveGate: Gate?
    /// Apple's limit.
    var maxReserved = 5
    init(installed: [String] = []) { _installed = Set(installed) }
    var log: [String] { lock.withLock { _log } }
    var reserved: [String] { lock.withLock { _reserved } }
    func count(_ prefix: String) -> Int { log.filter { $0.hasPrefix(prefix) }.count }
    func installed(_ l: String) async -> Bool { lock.withLock { _installed.contains(l) } }
    func install(_ l: String, progress: @escaping @Sendable (Double) -> Void) async throws {
        lock.withLock { _log.append("install \(l)") }
        progress(0.42)
        if let g = installGate { await g.wait() }
        if failInstall { throw Failure() }
        lock.withLock { _ = _installed.insert(l) }
    }
    func probe(_ l: String) async throws {
        lock.withLock { _log.append("probe \(l)") }
        if failProbe { throw Failure() }
    }
    func reserve(_ l: String) async -> Bool {
        lock.withLock { _log.append("reserve \(l)") }
        if let g = reserveGate { await g.wait() }
        return lock.withLock {
            if _reserved.contains(l) { return true }
            if _reserved.count >= maxReserved { return false }
            _reserved.append(l)
            return true
        }
    }
    func release(_ l: String) async { lock.withLock { _log.append("release \(l)"); _reserved.removeAll { $0 == l } } }
}

@MainActor private final class FakeEars: LanguageListener {
    var asked: [String?] = []
    func listen(in l: String?) { asked.append(l) }
}

private func tableData(checked: Set<String>, version: Int = 1) -> Data {
    let codes = ["de": "de-DE", "es": "es-ES", "fr": "fr-FR", "it": "it-IT", "pt": "pt-BR", "ja": "ja-JP", "ko": "ko-KR"]
    var langs: [String: Any] = [:]
    for (c, l) in codes {
        langs[c] = ["checked": checked.contains(c), "locales": [l], "english_name": Locale(identifier: "en").localizedString(forLanguageCode: c) ?? c,
                    "own_name": c, "spaced": c != "ja", "names": ["robin", "robyn"], "say_yes": "Robin, yes",
                    "stop": ["stopp"], "no": ["nein"], "wait": ["warte"], "go_on": ["weiter"], "yes": ["ja mach das"], "yes_alone": ["ja mach das"],
                    "open": ["öffne {}"], "question_words": [], "question_end": []] as [String: Any]
    }
    return try! JSONSerialization.data(withJSONObject: ["version": version, "_about": "", "languages": langs] as [String: Any])
}

private func table(checked: Set<String>) -> Tongues { Tongues.parse(tableData(checked: checked)) }

@MainActor private final class Rig {
    let models: FakeModels
    let ears = FakeEars()
    let c: VoiceLanguageController
    var sent: [[String: Any]] = []
    var written: [String?] = []
    /// robind answers a write with the new setting.
    var robindConfirms = true

    init(installed: [String] = [], checked: Set<String> = ["de", "es"], known: Bool = true, selected: String? = nil, system: String? = "en") {
        models = FakeModels(installed: installed)
        c = VoiceLanguageController(tongues: table(checked: checked), models: models, systemLanguage: system)
        c.listener = ears
        c.send = { [unowned self] in self.sent.append($0) }
        c.write = { [unowned self] v in
            self.written.append(v)
            if self.robindConfirms { self.c.setting(v, daemonKnows: known) }
        }
        c.setting(selected, daemonKnows: known)
    }

    func until(_ what: String, _ ok: () -> Bool) async {
        for _ in 0..<400 where !ok() { try? await Task.sleep(for: .milliseconds(5)) }
        check(ok(), what)
    }

    /// What `speech` said, as "listening/wanted".
    var speech: [String] { sent.filter { $0["type"] as? String == "speech" }.map { "\($0["lang"] as? String ?? "?")/\($0["wanted"] as? String ?? "?")" } }
}

// MARK: tests

@MainActor
func voiceLanguageTests() async -> Int {
    theTableOfTheDaemon()
    theTableIsReadOrRefused()
    theSettingMeansOneLanguage()
    await theRecogniserIsChosenWithoutADownload()
    await anOlderRobindListensInEnglish()
    await browsingDownloadsNothing()
    await aModelThatIsMissingWaitsForTheButton()
    await theValueIsWrittenAfterTheModelStarts()
    await aModelThatFailsChangesNothing()
    await tryAgainAndUseEnglish()
    await cancelAndLateResults()
    await anotherChoiceReplacesTheOne()
    await robindIsToldWhatListens()
    await aCodeWrittenByHandWaitsForTheButton()
    await sixChangesInARow()
    await nothingIsApprovedByTheApp()
    vocabularyAtTheCap()
    theWordsOfALanguage()
    theVoiceOfAnAnswer()
    theStatusPhrases()
    return LangTests.failed
}

private func theTableOfTheDaemon() {
    // The file robind compiles in, read as it is.
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("crates/robind/src/tongues.json")
    let t = Tongues.load(at: url)
    check(Set(t.all.keys) == Set(Tongues.order), "the nine languages of the table")
    check(t.all["de"]?.locale == "de-DE" && t.all["ja"]?.spaced == false && t.all["ko"]?.names.first == "로빈", "with their locale, spacing and name")
    check(t.all["de"]?.open == ["öffne {}", "starte {}"] && t.all["hi"]?.stop.first == "रुको", "and their words")
}

private func theTableIsReadOrRefused() {
    let some = table(checked: ["es", "de", "ko"])
    check(some.offered.map(\.code) == ["de", "es", "ko"], "the checked languages are offered, in the order of the picker")
    check(some.offered(locale: "de_de")?.code == "de" && some.offered(locale: "ES-es")?.code == "es", "a locale is found in any spelling")
    check(some.offered(locale: "fr-FR") == nil && some.known(locale: "fr-FR")?.code == "fr", "a language that is not checked is known but not offered")
    check(table(checked: []).offered.isEmpty, "with no language checked none is offered")
    check(Tongues.parse(Data("{}".utf8)).all.isEmpty && Tongues.parse(Data("nonsense".utf8)).all.isEmpty, "a table that is not one knows nothing")
    check(Tongues.parse(tableData(checked: ["de"])).all.count == 7, "the same table, in the version that is known, is read whole")
    check(Tongues.parse(tableData(checked: ["de"], version: 2)).all.isEmpty && Tongues.parse(tableData(checked: ["de"], version: 0)).all.isEmpty, "nor one of another version, however well it is made")
    check(Tongues.parse(Data(#"{"version":1,"languages":{"de":{"checked":true}}}"#.utf8)).all.isEmpty, "nor one with a language that lacks its words")
    check(Tongues.load(at: nil).all.isEmpty && Tongues.load(at: URL(fileURLWithPath: "/nonexistent/tongues.json")).all.isEmpty, "nor a missing file")
}

private func theSettingMeansOneLanguage() {
    let t = table(checked: ["de", "es"])
    func r(_ s: String?, _ sys: String? = "de") -> VoiceLanguageChoice { .resolve(selected: s, tongues: t, systemLanguage: sys) }
    check(r(nil).wanted == .english && r(nil).note == nil && r("").wanted == .english, "nothing set is English")
    check(r("de-DE").wanted == .language(t.all["de"]!), "a locale of a checked language")
    check(r("system", "de").wanted == .language(t.all["de"]!), "the Mac's language when it is checked")
    check(r("system", "en").wanted == .english && r("system", "en").note == nil, "English on a Mac in English, nothing to say")
    check(r("system", "sv").wanted == .english && r("system", "sv").note == .systemUnknown("sv"), "a Mac in a language without a table: English, and it says so")
    check(r("fr-FR").wanted == .english && r("fr-FR").note == .notOffered("fr-FR"), "a language that is not checked counts as English")
    check(r("xx-XX").wanted == .english && r("xx-XX").note == .notOffered("xx-XX"), "so does one that is not in the table")
}

// MARK: the recogniser

private func theRecogniserIsChosenWithoutADownload() async {
    typealias P = RecogniserPlan
    check(P.steps(wanted: nil, region: "en-GB", previous: nil) == [.init(locale: "en-GB", mayDownload: true), .init(locale: "en-US", mayDownload: true)],
          "English is the region's, then en-US, as before")
    check(P.steps(wanted: "de-DE", region: "en-GB", previous: "en-GB") == [.init(locale: "de-DE", mayDownload: false), .init(locale: "en-GB", mayDownload: true)],
          "a language never downloads, and the old recogniser follows it")
    check(P.steps(wanted: "de-DE", region: "en-US", previous: "fr-FR") == [.init(locale: "de-DE", mayDownload: false), .init(locale: "fr-FR", mayDownload: false)],
          "the old one is another language: it does not download either")
    check(P.steps(wanted: "de-DE", region: "en-US", previous: nil).first?.mayDownload == false, "at launch too")

    func run(_ steps: [P.Step], wanted: String?, installed: Set<String>, fails: Set<String> = []) async -> (P.Outcome, [String]) {
        var started: [String] = []
        let out = await P.run(steps, wanted: wanted, installed: { installed.contains($0) }, start: { l, dl in started.append("\(l) \(dl)"); return !fails.contains(l) })
        return (out, started)
    }
    var results: [(P.Outcome, [String])] = []
    let s = P.steps(wanted: "de-DE", region: "en-US", previous: "en-US")
    results.append(await run(s, wanted: "de-DE", installed: []))
    results.append(await run(s, wanted: "de-DE", installed: ["de-DE"], fails: ["de-DE"]))
    results.append(await run(s, wanted: "de-DE", installed: ["de-DE"]))
    results.append(await run(P.steps(wanted: nil, region: "en-GB", previous: nil), wanted: nil, installed: [], fails: ["en-GB"]))
    results.append(await run(P.steps(wanted: "de-DE", region: "en-US", previous: nil), wanted: "de-DE", installed: []))
    check(results[0].0 == .init(running: "en-US", why: .notInstalled) && results[0].1 == ["en-US true"], "a model that is not here is never started: the old recogniser stays, and it is said why")
    check(results[1].0 == .init(running: "en-US", why: .start) && results[1].1 == ["de-DE false", "en-US true"], "one that does not start leaves the old one, and says so")
    check(results[2].0 == .init(running: "de-DE", why: nil) && results[2].1 == ["de-DE false"], "one that starts is the recogniser, with nothing to say")
    check(results[3].0 == .init(running: "en-US", why: nil) && results[3].1 == ["en-GB true", "en-US true"], "English falls back to en-US as before, without a report")
    check(results[4].0 == .init(running: "en-US", why: .notInstalled), "at launch with a language whose model went: English listens, flagged")
}

// MARK: the controller

@MainActor private func anOlderRobindListensInEnglish() async {
    let r = Rig(installed: ["de-DE"], known: false, selected: "de-DE")
    check(r.c.wantedLocale == nil, "an older robind, which only knows English, gets an English recogniser")
    check(r.c.choices.map { $0.title } == ["English (your region)"], "and offers no other language")
    if case .note = r.c.row {} else { check(false, "and the row says why") }
    r.c.pick("de-DE")
    try? await Task.sleep(for: .milliseconds(60))
    await r.c.settled()
    check(r.written.isEmpty && r.models.log.isEmpty && r.models.reserved.isEmpty, "a pick of another language does nothing")
    if case .note = r.c.row {} else { check(false, "and the row still says why") }
    r.c.setting(nil, daemonKnows: false)
    check(r.c.row == .ready, "with English set it has nothing to say")
}

@MainActor private func browsingDownloadsNothing() async {
    let r = Rig()
    _ = r.c.choices
    check(r.c.choices.map { $0.title } == ["English (your region)", "Same as this Mac", "German", "Spanish"], "the picker: English, this Mac, the checked languages")
    r.c.setting(nil, daemonKnows: true)
    r.c.tongues = table(checked: ["de", "es", "fr"])
    check(r.models.log.isEmpty, "looking through the list asks Apple for nothing")
    check(Rig(checked: []).c.choices.map { $0.title } == ["English (your region)"], "with no language checked there is only English")
}

@MainActor private func aModelThatIsMissingWaitsForTheButton() async {
    let r = Rig()
    r.c.pick("de-DE")
    await r.until("the row asks for the model") { r.c.row == .needsModel("German") }
    check(r.written.isEmpty && r.models.count("install") == 0, "nothing is written or downloaded by the pick")
    check(r.c.shown == "de-DE" && r.c.selected == nil && r.ears.asked.allSatisfy { $0 == nil }, "the picker shows German, and Robin still listens in English")
    check(!r.speech.contains { $0.hasSuffix("/de-DE") }, "robind is not told that German is wanted")
}

@MainActor private func theValueIsWrittenAfterTheModelStarts() async {
    let r = Rig()
    r.c.pick("de-DE")
    await r.until("needs the model") { r.c.row == .needsModel("German") }
    r.c.download()
    await r.c.settled()
    check(r.models.log == ["install de-DE", "probe de-DE", "reserve de-DE"], "download, then the proof that it starts, then the place: \(r.models.log)")
    check(r.written == ["de-DE"], "and only then the value is written, once")
    await r.until("the recogniser is asked for German") { r.ears.asked.last == .some("de-DE") }
    check(r.c.row == .ready, "the row is quiet again")
    // An installed model: no download, the same proof.
    let s = Rig(installed: ["es-ES"])
    s.c.pick("es-ES")
    await s.until("written") { s.written == ["es-ES"] }
    check(s.models.count("install") == 0 && s.models.count("probe es-ES") == 1, "an installed model is proved, not downloaded")
}

@MainActor private func aModelThatFailsChangesNothing() async {
    let r = Rig()
    r.models.failInstall = true
    r.c.pick("de-DE")
    await r.until("needs the model") { r.c.row == .needsModel("German") }
    r.c.download()
    await r.c.settled()
    check(r.c.row == .failed("German"), "a failed download says so")
    check(r.written.isEmpty && r.ears.asked == [nil], "nothing is written and the recogniser is not touched")
    let p = Rig(installed: ["de-DE"])
    p.models.failProbe = true
    p.c.pick("de-DE")
    await p.until("failed") { p.c.row == .failed("German") }
    check(p.written.isEmpty && p.ears.asked == [nil] && p.models.reserved.isEmpty, "a recogniser that does not start: nothing written, English kept, no place held")
    check(p.c.active == "" && !p.speech.contains { $0.hasPrefix("de-DE") }, "and robind is not told that German listens")
}

@MainActor private func tryAgainAndUseEnglish() async {
    let r = Rig()
    r.models.failInstall = true
    r.c.pick("de-DE")
    await r.until("needs the model") { r.c.row == .needsModel("German") }
    r.c.download(); await r.c.settled()
    r.models.failInstall = false
    r.c.download(); await r.c.settled()
    check(r.written == ["de-DE"] && r.models.count("install") == 2, "Try again installs once more and writes")
    let e = Rig()
    e.models.failInstall = true
    e.c.pick("de-DE")
    await e.until("needs") { e.c.row == .needsModel("German") }
    e.c.download(); await e.c.settled()
    e.c.useEnglish()
    check(e.c.row == .ready && e.c.shown == nil && e.written.isEmpty, "Use English drops what failed, with nothing to write when English is set")
    // Set to German by hand, and the user goes back.
    let h = Rig(installed: [], selected: "de-DE")
    h.c.recogniser(running: "en-US", why: .notInstalled)
    check(h.c.row == .needsModel("German"), "a German that is set and cannot start asks for its model")
    h.c.useEnglish()
    check(h.written == [nil] && h.c.wantedLocale == nil && h.c.row == .ready, "Use English writes English")
}

@MainActor private func cancelAndLateResults() async {
    let r = Rig()
    let gate = Gate()
    r.models.installGate = gate
    r.c.pick("de-DE")
    await r.until("needs the model") { r.c.row == .needsModel("German") }
    r.c.download()
    await r.until("downloading, with its percent") { r.c.row == .downloading("German", percent: 42) }
    r.c.cancel()
    check(r.c.row == .needsModel("German"), "Cancel puts the button back")
    gate.release()
    try? await Task.sleep(for: .milliseconds(80))
    check(r.written.isEmpty && r.models.count("probe") == 0 && r.models.reserved.isEmpty, "a download that ends after Cancel writes, starts and keeps nothing")
    // The old one comes back late, after another choice.
    let s = Rig()
    let g2 = Gate()
    s.models.installGate = g2
    s.c.pick("de-DE")
    await s.until("needs") { s.c.row == .needsModel("German") }
    s.c.download()
    await s.until("downloading") { s.c.row == .downloading("German", percent: 42) }
    s.c.pick(nil)
    g2.release()
    try? await Task.sleep(for: .milliseconds(80))
    check(s.written.isEmpty && s.c.row == .ready && s.models.count("probe") == 0, "a late result after English was picked changes nothing")
    // The place is being reserved when the user changes their mind.
    let q = Rig(installed: ["de-DE"])
    let g3 = Gate()
    q.models.reserveGate = g3
    q.c.pick("de-DE")
    await q.until("the place is asked for") { q.models.count("reserve") == 1 }
    q.c.pick(nil)
    g3.release()
    try? await Task.sleep(for: .milliseconds(80))
    check(q.written.isEmpty && q.models.reserved.isEmpty && q.models.count("release") == 1, "a place that arrives after the choice was dropped is given back")
}

@MainActor private func anotherChoiceReplacesTheOne() async {
    let r = Rig(installed: ["es-ES"])
    let gate = Gate()
    r.models.installGate = gate
    r.c.pick("de-DE")
    await r.until("needs German") { r.c.row == .needsModel("German") }
    r.c.download()
    await r.until("downloading") { r.c.row == .downloading("German", percent: 42) }
    r.c.pick("es-ES")
    await r.until("Spanish is written") { r.written == ["es-ES"] }
    gate.release()
    try? await Task.sleep(for: .milliseconds(80))
    check(r.written == ["es-ES"] && r.models.count("probe de-DE") == 0, "the older try ends with nothing: only the newer choice is written")
    check(r.c.wantedLocale == "es-ES" && r.c.row == .ready, "and Spanish is what is wanted")
    // The setting is changed from outside while a model waits.
    let s = Rig()
    s.c.pick("de-DE")
    await s.until("needs") { s.c.row == .needsModel("German") }
    s.c.setting("es-ES", daemonKnows: true)
    check(s.c.shown == "es-ES" && s.c.row != .needsModel("German"), "a change of the setting from outside drops what waited for a model")
}

@MainActor private func robindIsToldWhatListens() async {
    let r = Rig(installed: ["de-DE"])
    check(r.speech == ["/en-US"], "at the start nothing listens and English is wanted")
    r.c.recogniser(running: "en-US", why: nil)
    check(r.speech == ["/en-US", "en-US/en-US"], "English listening and wanted: the same locale on both sides")
    r.c.pick("de-DE")
    await r.until("written") { r.written == ["de-DE"] }
    check(r.speech.last == "en-US/de-DE", "German wanted while English still listens: they differ, so no spoken yes")
    r.c.recogniser(running: "en-US", why: nil)
    try? await Task.sleep(for: .milliseconds(40))
    check(r.models.reserved == ["de-DE"] && r.models.count("release") == 0, "and the place of the wanted German is kept while English listens")
    r.c.recogniser(running: "", why: nil)
    r.c.recogniser(running: "de-DE", why: nil)
    check(Array(r.speech.suffix(2)) == ["/de-DE", "de-DE/de-DE"], "the old recogniser stops, then German listens: each is said")
    r.c.setting(nil, daemonKnows: true)
    check(r.speech.last == "de-DE/en-US", "English wanted again while German listens")
    r.c.recogniser(running: "", why: nil)
    r.c.recogniser(running: "en-US", why: nil)
    r.c.setting("de-DE", daemonKnows: true)
    r.c.recogniser(running: "", why: nil)
    r.c.recogniser(running: "de-DE", why: nil)
    let n = r.speech.count
    r.c.recogniser(running: "de-DE", why: nil)
    check(r.speech.count == n, "the same thing twice is said once")
    r.c.connected()
    check(r.speech.count == n + 1 && r.speech.last == "de-DE/de-DE", "a new connection says it again")
    // A language that failed: English listens, and it is a difference robind sees.
    let f = Rig(installed: ["de-DE"], selected: "de-DE")
    f.c.recogniser(running: "en-US", why: .start)
    check(f.speech.last == "en-US/de-DE" && f.c.row == .failed("German"), "a German that did not start: English listens, German is wanted, the row says so")
    check(Set(f.sent.compactMap { $0["type"] as? String }) == ["speech"], "and only `speech` was sent")
}

@MainActor private func aCodeWrittenByHandWaitsForTheButton() async {
    let r = Rig(selected: "de-DE")
    check(r.ears.asked.isEmpty || r.ears.asked == [nil], "the file says German: nothing is downloaded to follow it")
    await r.until("the recogniser is asked for German, to use it if it is there") { r.ears.asked.last == .some("de-DE") }
    r.c.recogniser(running: "en-US", why: .notInstalled)
    check(r.c.row == .needsModel("German") && r.models.count("install") == 0 && r.written.isEmpty, "the Download button, and nothing else changes")
    check(r.models.count("reserve") == 0 && r.models.reserved.isEmpty, "no place is reserved for a model that is not here")
    r.c.download()
    await r.c.settled()
    check(r.models.count("install") == 1 && r.written.isEmpty, "the file already says German: nothing is written again")
    await r.until("and the recogniser is asked again") { r.ears.asked.filter { $0 == "de-DE" }.count == 2 }
    // A code that is not checked.
    let u = Rig(selected: "fr-FR")
    check(u.c.wantedLocale == nil && u.c.row == .note("Robin doesn\u{2019}t offer French yet. It listens in English."), "a code of a language that is not checked is English, with a sentence")
    let s = Rig(selected: "system", system: "sv")
    check(s.c.wantedLocale == nil && s.c.row == .note("Robin doesn\u{2019}t know Swedish yet. It listens in English."), "the Mac in Swedish: it says so")
}

@MainActor private func sixChangesInARow() async {
    let r = Rig(installed: ["de-DE", "es-ES", "fr-FR", "it-IT", "pt-BR", "ja-JP", "ko-KR"], checked: ["de", "es", "fr", "it", "pt", "ja", "ko"])
    r.c.recogniser(running: "en-US", why: nil)
    for l in ["de-DE", "es-ES", "fr-FR", "it-IT", "pt-BR", "ja-JP", "ko-KR"] {
        r.c.pick(l)
        await r.until("\(l) is written") { r.written.last == .some(l) }
        await r.until("and asked of the recogniser") { r.ears.asked.last == .some(l) }
        // The recogniser switches: nothing, then the language.
        r.c.recogniser(running: "", why: nil)
        r.c.recogniser(running: l, why: nil)
        await r.until("the old place is released") { r.models.reserved == [l] }
    }
    check(r.written.count == 7 && r.models.count("reserve") >= 7, "seven changes, past Apple's five places, all go through")
    check(r.models.reserved == ["ko-KR"] && r.c.row == .ready, "only the language that listens keeps a place")
    r.c.pick(nil)
    check(r.written.last! == nil && r.c.wantedLocale == nil, "back to English")
}

@MainActor private func nothingIsApprovedByTheApp() async {
    // Through restarts, changes, a reconnect, a fallback and a late callback the app sends `speech` and nothing else.
    let r = Rig(installed: ["de-DE", "es-ES"])
    r.c.recogniser(running: "en-US", why: nil)
    r.c.pick("de-DE"); await r.until("de") { r.written.last == .some("de-DE") }
    r.c.recogniser(running: "", why: nil); r.c.recogniser(running: "de-DE", why: nil)
    r.c.connected()
    r.c.setting("es-ES", daemonKnows: true)
    r.c.recogniser(running: "", why: nil); r.c.recogniser(running: "en-US", why: .start)
    r.c.recogniser(running: "de-DE", why: nil)
    r.c.connected()
    check(Set(r.sent.compactMap { $0["type"] as? String }) == ["speech"], "only `speech`: no choice, no answer, no text")
    check(r.sent.allSatisfy { Set($0.keys) == ["type", "lang", "wanted"] }, "with exactly its three fields")
}

// MARK: the words and the voice

private func vocabularyAtTheCap() {
    let apps = (0..<400).map { "App\($0)" }
    let people = (0..<120).map { "Person\($0)" }
    let english = Vocabulary.compose(language: nil, apps: apps, people: people)
    check(english.count == 300, "the cap is 300: \(english.count)")
    check(Vocabulary.englishPhrases.allSatisfy { english.contains($0) }, "every English phrase stays at the cap, the routing to the dot and Codex and the recurring ones too")
    check(["Robin, ask my dot", "ask Codex to", "do it here", "every Monday", "every night", "keep an eye on", "whenever"].allSatisfy(english.contains), "named")
    check(Vocabulary.sites.allSatisfy(english.contains), "and every site")
    check(english.first == "Robin" && english.contains("App0") && !english.contains("App399") && !english.contains("Person0"), "the cut falls on the end of the apps, before the people")
    // A site that is also an app, past the cut.
    let overlap = Vocabulary.compose(language: nil, apps: apps + ["Linear", "Gemini"], people: people)
    check(overlap.count == 300 && Vocabulary.sites.allSatisfy(overlap.contains), "a site that is also an installed app is not cut with the apps")
    check(Set(overlap.map { $0.lowercased() }).count == overlap.count, "each name once")
    let few = Vocabulary.compose(language: nil, apps: ["Notes", "Notes", "robin"], people: ["Dana", "notes"])
    check(few.contains("Notes") && few.contains("Dana") && few.filter { $0.lowercased() == "notes" }.count == 1 && few.filter { $0.lowercased() == "robin" }.count == 1,
          "below the cap everything is there, once")
    check(few.count == Vocabulary.englishPhrases.count + 2 + Vocabulary.sites.count, "with nothing added or lost")

    // A language replaces the English phrases and keeps everything else under the same limit.
    let de = table(checked: ["de"]).all["de"]!
    let german = Vocabulary.compose(language: de, apps: apps, people: people)
    check(german.count == 300, "the same cap for a language: \(german.count)")
    check(german.first == "Robin" && german.contains("Robin, stopp") && german.contains("Robin, nein") && german.contains("Robin, öffne"), "the name and the words of the table")
    check(!german.contains("Robin, open") && !german.contains("every Monday") && !german.contains("Robin, ask Codex") && !german.contains("Hey Robin"), "none of the English phrases")
    check(Vocabulary.sites.allSatisfy(german.contains) && german.contains("App0"), "the sites and the apps stay")
    let withPeople = Vocabulary.compose(language: de, apps: Array(apps.prefix(100)), people: people)
    check(people.allSatisfy(withPeople.contains) && apps.prefix(100).allSatisfy(withPeople.contains), "with room, the apps and the people of the history stay")
    check(!german.contains { $0.lowercased().contains("yes") || $0.contains("ja mach") || $0.contains("Robin, ja") }, "never a yes: leaning towards one would only make a false yes likelier")
    // English as it was: the phrases, then apps, people and sites in the old order.
    check(Array(few.prefix(Vocabulary.englishPhrases.count)) == Vocabulary.englishPhrases, "English starts with its phrases, unchanged")
}

private func theWordsOfALanguage() {
    let t = table(checked: ["de", "ja"])
    let de = Vocabulary.phrases(for: t.all["de"])
    check(de.contains("Robin") && de.contains("Robin, stopp") && de.contains("Robin, warte") && de.contains("Robin, weiter") && de.contains("Robin, öffne"), "German: name, stop, wait, go on, open")
    check(!de.contains("Robyn") && !de.contains { $0.contains("ja mach") || $0.lowercased().contains("yes") }, "not the misspelling, not a yes")
    var ja = t.all["ja"]!
    ja.names = ["ロビン", "robin"]; ja.open = ["{}を開いて"]
    let jp = Vocabulary.phrases(for: ja)
    check(jp.contains("ロビン") && jp.contains("Robin") && jp.contains("ロビン、stopp") && jp.contains("を開いて"), "Japanese has no spaces: the mark 、 and the ending of the opening")
    check(Vocabulary.phrases(for: nil) == Vocabulary.englishPhrases, "English as it was")
}

private func theVoiceOfAnAnswer() {
    func v(_ id: String, _ lang: String, _ q: VoiceInfo.Quality = .basic) -> VoiceInfo { VoiceInfo(id: id, name: id, language: lang, quality: q) }
    let all = [v("en.ava", "en-US", .premium), v("de.anna", "de-DE"), v("de.petra", "de-DE", .premium), v("de.sarah", "de-AT", .enhanced), v("es.mia", "es-ES")]
    check(VoiceChoice.pick(chosen: "en.ava", lang: "de-DE", voices: all)?.id == "de.petra", "German text, an English voice picked: the best German voice of the region")
    check(VoiceChoice.pick(chosen: "de.anna", lang: "de-DE", voices: all)?.id == "de.anna", "the picked voice when it speaks the language")
    check(VoiceChoice.pick(chosen: nil, lang: "de-AT", voices: all)?.id == "de.sarah", "the exact region before the best of the language")
    check(VoiceChoice.pick(chosen: nil, lang: "de-CH", voices: all)?.id == "de.petra", "else the best for the language")
    check(VoiceChoice.pick(chosen: nil, lang: "ja-JP", voices: all) == nil, "no voice for it: nil, and Robin reads nothing")
    check(!VoiceChoice.fits(chosen: "de.anna", base: "en", voices: all) && VoiceChoice.fits(chosen: "en.ava", base: "en", voices: all)
          && !VoiceChoice.fits(chosen: "gone", base: "en", voices: all) && !VoiceChoice.fits(chosen: nil, base: "en", voices: all),
          "a German voice never says a fixed English sentence")
}

private func theStatusPhrases() {
    let t = table(checked: ["de", "ja"])
    check(t.all["de"]!.sayThis() == ["Robin, öffne Calculator", "Robin, stopp"], "German phrases, from the table")
    var ja = t.all["ja"]!
    ja.names = ["ロビン", "robin"]
    check(ja.sayThis(app: "メモ") == ["ロビン、öffne メモ", "ロビン、stopp"], "unspaced: the mark 、")
}
