import Combine
import Foundation
import Speech

// The voice language of the app (docs/PROTOCOL.md, "Voice language"; PK8 5). robind decides what counts as a yes.
// This side decides only which recogniser runs, tells robind which one (`speech`), and never moves on to a language
// whose model is not on this Mac without the user pressing Download.

/// What the recogniser has to try, in order, and how it ends. Pure: the Apple parts come in as closures.
enum RecogniserPlan {
    struct Step: Equatable, Sendable {
        var locale: String
        /// Only English may fetch its model by itself, as before. Another language only with the Download button.
        var mayDownload: Bool
    }

    /// Why the wanted language did not start.
    enum Why: Equatable, Sendable { case notInstalled, start }

    struct Outcome: Equatable, Sendable {
        /// The locale that listens now. nil: none could be started.
        var running: String?
        /// The language was chosen and is not the one that listens. Never silent: the app reports it.
        var why: Why?
    }

    /// `wanted`: nil is English for the region (`region`), as before. `previous`: the locale that listened until now, which
    /// stays when the new one cannot start. English is never the quiet answer to a failed language: it is the old recogniser
    /// or, at launch, the one Robin has to listen with, and in both cases the report says that it is not what was chosen.
    static func steps(wanted: String?, region: String, previous: String?) -> [Step] {
        let english = [Step(locale: region, mayDownload: true)] + (Tongues.canonical(region) == "en-us" ? [] : [Step(locale: "en-US", mayDownload: true)])
        guard let wanted, !Tongues.isEnglish(wanted) else { return english }
        var out = [Step(locale: wanted, mayDownload: false)]
        if let previous, !previous.isEmpty, Tongues.canonical(previous) != Tongues.canonical(wanted) {
            out.append(Step(locale: previous, mayDownload: Tongues.isEnglish(previous)))
            return out
        }
        return out + english
    }

    static func run(_ steps: [Step], wanted: String?, installed: (String) async -> Bool,
                    start: (String, Bool) async -> Bool) async -> Outcome {
        let english = wanted.map(Tongues.isEnglish) ?? true
        var first: Why?
        for (i, s) in steps.enumerated() {
            if !s.mayDownload, !(await installed(s.locale)) {
                if i == 0 { first = .notInstalled }
                continue
            }
            if await start(s.locale, s.mayDownload) {
                let isWanted = wanted.map { Tongues.canonical($0) == Tongues.canonical(s.locale) } ?? true
                return Outcome(running: s.locale, why: isWanted || english ? nil : first ?? .start)
            }
            if i == 0 { first = .start }
        }
        return Outcome(running: nil, why: english ? nil : first)
    }
}

/// What Apple's speech models do. The tests bring one that touches nothing.
protocol SpeechModels: Sendable {
    var canInstall: Bool { get }
    func installed(_ locale: String) async -> Bool
    /// Downloads and installs. `progress` is 0 to 1. Only the Download button calls this.
    func install(_ locale: String, progress: @escaping @Sendable (Double) -> Void) async throws
    /// Builds a recogniser for the locale, loads its model and drops it again: the proof that it starts.
    func probe(_ locale: String) async throws
    /// An app may reserve five languages. The one that is not used any more is released.
    func reserve(_ locale: String) async -> Bool
    func release(_ locale: String) async
}

extension SpeechModels {
    var canInstall: Bool { true }
}

struct SpeechModelUnavailable: Error {}

/// Apple's models, for the running app. Never called by a test.
@available(macOS 26, *)
struct AppleSpeechModels: SpeechModels {

    private func transcriber(_ locale: String) -> DictationTranscriber {
        DictationTranscriber(locale: Locale(identifier: locale), preset: .progressiveShortDictation)
    }

    func installed(_ locale: String) async -> Bool {
        let want = Tongues.canonical(locale)
        return await DictationTranscriber.installedLocales.contains { Tongues.canonical($0.identifier(.bcp47)) == want }
    }

    func install(_ locale: String, progress: @escaping @Sendable (Double) -> Void) async throws {
        guard let req = try await AssetInventory.assetInstallationRequest(supporting: [transcriber(locale)]) else { return }
        nonisolated(unsafe) let p = req.progress
        let watch = Task { while !Task.isCancelled { progress(p.fractionCompleted); try? await Task.sleep(for: .milliseconds(250)) } }
        defer { watch.cancel() }
        try await req.downloadAndInstall()
    }

    func probe(_ locale: String) async throws {
        let tr = transcriber(locale)
        guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [tr]) else { throw SpeechModelUnavailable() }
        let an = SpeechAnalyzer(modules: [tr])
        do { try await an.prepareToAnalyze(in: fmt) } catch { await an.cancelAndFinishNow(); throw error }
        await an.cancelAndFinishNow()
    }

    func reserve(_ locale: String) async -> Bool { (try? await AssetInventory.reserve(locale: Locale(identifier: locale))) ?? false }
    func release(_ locale: String) async { _ = await AssetInventory.release(reservedLocale: Locale(identifier: locale)) }
}

/// A model that is never there, for a window that has no app behind it.
struct NoSpeechModels: SpeechModels {
    func installed(_ locale: String) async -> Bool { false }
    func install(_ locale: String, progress: @escaping @Sendable (Double) -> Void) async throws { throw SpeechModelUnavailable() }
    func probe(_ locale: String) async throws { throw SpeechModelUnavailable() }
    func reserve(_ locale: String) async -> Bool { false }
    func release(_ locale: String) async {}
}

/// The recogniser that follows the language. `Ears` in the app.
@MainActor protocol LanguageListener: AnyObject {
    /// Listen in this locale. nil: English for the region, as always. Idempotent: the same locale again does nothing.
    func listen(in locale: String?)
}

@MainActor
final class VoiceLanguageController: ObservableObject {
    /// What the row under the picker says (PK8 5.5).
    enum Row: Equatable {
        case ready
        /// "Needs Apple's German speech model. Apple doesn't show its size." and Download.
        case needsModel(String)
        /// "Downloading… 42%" and Cancel. `percent` nil: the model is there and starts.
        case downloading(String, percent: Int?)
        /// "Apple's German speech model could not be loaded." with Try again and Use English.
        case failed(String)
        /// A sentence: Robin does not know the language, or its helper is too old.
        case note(String)
    }

    @Published private(set) var row: Row = .ready

    // Inputs.
    var tongues: Tongues { didSet { evaluate() } }
    let models: SpeechModels
    /// The language of this Mac, `de`. nil: unknown.
    var systemLanguage: String?
    weak var listener: LanguageListener?
    /// Writes `voice_language`: nil is English. A write is not a change until robind says so (`setting`).
    var write: (String?) -> Void = { _ in }
    /// Messages to robind.
    var send: ([String: Any]) -> Void = { _ in }

    // State.
    private(set) var selected: String?
    private(set) var daemonKnows = false
    /// The locale that listens. Empty: none.
    private(set) var active = ""
    private(set) var englishLocale = "en-US"
    private var wanted: Wanted = .english
    private var note: VoiceLanguageChoice.Note?
    /// The target the user picked or the file names, whose model is missing, downloads or did not start. `value` is what
    /// `voice_language` becomes when it works.
    private struct Target { var tongue: Tongue; var value: String }
    private var awaiting: Target?
    private var failure: RecogniserPlan.Why?
    private var phase: Row?
    /// The last try of `awaiting` failed (the download, or the proof that it starts).
    private var attemptFailed = false
    private var token = 0
    private var job: Task<Void, Never>?
    private var reserved: [String] = []
    private var lastSent: (String, String)?
    /// The locale the listener was last asked for.
    private var asked: String??

    init(tongues: Tongues, models: SpeechModels, systemLanguage: String?) {
        self.tongues = tongues
        self.models = models
        self.systemLanguage = systemLanguage
    }

    /// The base language of what is spoken: `en`, `de`. Read by the voice picker from another thread.
    nonisolated var spokenLanguage: String { lock.withLock { spoken } }
    private nonisolated let lock = NSLock()
    private nonisolated(unsafe) var spoken = "en"

    /// The picker's value: what waits for its model, else what is set.
    var shown: String? { awaiting?.value ?? selected }

    /// English, then "Same as this Mac" when a language is offered, then the offered languages. Only a robind that has the
    /// tables offers any.
    var choices: [(value: String?, title: String)] {
        var out: [(value: String?, title: String)] = [(value: nil, title: "English (your region)")]
        guard daemonKnows, !tongues.offered.isEmpty else { return out }
        out.append((value: "system", title: "Same as this Mac"))
        for t in tongues.offered { out.append((value: t.locale, title: t.englishName)) }
        return out
    }

    /// The language whose words Robin hears now: the one that is wanted and runs. nil: English.
    var sayingTongue: Tongue? {
        guard case .language(let t) = wanted, Tongues.canonical(active) == Tongues.canonical(t.locale) else { return nil }
        return t
    }

    /// The locale Robin should listen in. nil: English for the region.
    var wantedLocale: String? { if case .language(let t) = wanted { t.locale } else { nil } }

    // MARK: what robind and the file say

    /// The value of `voice_language` robind uses, from every `settings_state`. `known`: the state has the key, so robind
    /// has the tables. An older robind does not: it only knows English, so Robin listens in English.
    func setting(_ value: String?, daemonKnows known: Bool) {
        daemonKnows = known
        if value != selected {
            selected = value
            // Something else changed the setting (a voice command, the file): what waited for a model is not wanted any more.
            if let a = awaiting, a.value != value { dropPending() }
        }
        evaluate()
    }

    private func evaluate() {
        let c = VoiceLanguageChoice.resolve(selected: selected, tongues: tongues, systemLanguage: systemLanguage)
        wanted = daemonKnows ? c.wanted : .english
        note = daemonKnows ? c.note : nil
        let w = wantedLocale
        lock.withLock { spoken = w.map(Tongues.base) ?? "en" }
        if asked == nil || asked! != w {
            asked = .some(w)
            listener?.listen(in: w)
            Task { [self] in
                // Changing the listener must not wait for Apple's asset lookup.
                guard let w, !reserved.contains(w), await models.installed(w),
                      asked == .some(w), !reserved.contains(w), await models.reserve(w) else { return }
                if asked == .some(w) || active == w { noteReserved(w) }
                else { await models.release(w) }
            }
        }
        refreshRow()
        sendSpeech()
    }

    private func noteReserved(_ l: String) { if !reserved.contains(l) { reserved.append(l) } }

    // MARK: what the recogniser says

    /// The recogniser started in `locale`, or stopped (empty). `why`: the language that is wanted did not start, and
    /// `locale` is what listens instead.
    func recogniser(running locale: String, why: RecogniserPlan.Why?) {
        active = locale
        if locale.isEmpty { return sendSpeech() }
        if Tongues.isEnglish(locale) { englishLocale = locale }
        failure = why
        if why == .notInstalled, case .language(let t) = wanted, awaiting == nil, job == nil {
            awaiting = Target(tongue: t, value: selected ?? t.locale)
        }
        // Apple keeps five places. Only what listens and what is wanted keeps one.
        let keep = [locale] + (wantedLocale.map { [$0] } ?? [])
        let drop = reserved.filter { r in !keep.contains { Tongues.canonical($0) == Tongues.canonical(r) } }
        reserved.removeAll { drop.contains($0) }
        if !drop.isEmpty { Task { [self] in for l in drop { await models.release(l) } } }
        refreshRow()
        sendSpeech()
    }

    /// `speech` goes out on each change of what listens or what is wanted, also from and to nothing.
    private func sendSpeech(force: Bool = false) {
        let pair = (active, wantedLocale ?? englishLocale)
        if !force, let last = lastSent, last == pair { return }
        lastSent = pair
        send(["type": "speech", "lang": pair.0, "wanted": pair.1])
    }

    /// A new connection to robind: it knows nothing of the old one.
    func connected() { sendSpeech(force: true) }

    // MARK: what the user does

    /// A choice of the picker. Nothing is written for a language until its model is here and starts.
    func pick(_ value: String?) {
        cancelJob()
        awaiting = nil; failure = nil; attemptFailed = false
        guard let value else { return writeIfNew(nil) }
        guard daemonKnows else { return }
        let target: Tongue?
        if value == "system" { target = tongues.offered(base: systemLanguage) }
        else if let t = tongues.offered(locale: value) { target = t }
        else { return }
        // The Mac speaks English, or a language Robin does not offer: "system" is English and says so.
        guard let t = target else { return writeIfNew(value) }
        let a = Target(tongue: t, value: value)
        awaiting = a
        phase = .downloading(t.englishName, percent: nil)
        refreshRow()
        let mine = token
        Task { [self] in
            let there = await models.installed(t.locale)
            guard token == mine else { return }
            if there { activate(a, install: false) } else { phase = nil; refreshRow() }
        }
    }

    /// The Download button, and Try again.
    func download() {
        guard let a = awaiting else { return }
        failure = nil; attemptFailed = false
        activate(a, install: models.canInstall)
    }

    func cancel() {
        guard job != nil || phase != nil else { return }
        cancelJob()
        attemptFailed = false
        refreshRow()
    }

    /// "Use English": what failed or waits for a model is dropped, and English is set.
    func useEnglish() {
        cancelJob()
        awaiting = nil; failure = nil; attemptFailed = false
        writeIfNew(nil)
        refreshRow()
    }

    private func writeIfNew(_ v: String?) {
        if v != selected { write(v) } else { evaluate() }
    }

    private func dropPending() {
        cancelJob()
        awaiting = nil
        failure = nil; attemptFailed = false
    }

    private func cancelJob() {
        token += 1
        job?.cancel(); job = nil
        phase = nil
    }

    /// Install if asked, prove that the recogniser starts, and only then write the value. The late result of an older try,
    /// or of one that the user cancelled, changes nothing.
    private func activate(_ a: Target, install: Bool) {
        cancelJob()
        let t = token, loc = a.tongue.locale, name = a.tongue.englishName
        awaiting = a
        phase = .downloading(name, percent: install ? 0 : nil)
        refreshRow()
        job = Task { [self] in
            var kind = RecogniserPlan.Why.start
            do {
                if install, !(await models.installed(loc)) {
                    kind = .notInstalled
                    try await models.install(loc) { p in
                        Task { @MainActor [weak self] in self?.progress(p, token: t, name: name) }
                    }
                    guard token == t else { return }
                    guard await models.installed(loc) else { throw SpeechModelUnavailable() }
                }
                kind = .start
                guard token == t else { return }
                phase = .downloading(name, percent: nil)
                refreshRow()
                try await models.probe(loc)
                guard token == t else { return }
                guard await models.reserve(loc) else { throw SpeechModelUnavailable() }
                guard token == t else { await models.release(loc); return }
                noteReserved(loc)
                awaiting = nil; failure = nil; attemptFailed = false; phase = nil; job = nil
                if selected != a.value { write(a.value) } else { asked = nil; evaluate() }
                refreshRow()
            } catch {
                guard token == t else { return }
                log("voice language \(a.tongue.code) did not \(kind == .notInstalled ? "install" : "start")")
                phase = nil; job = nil
                failure = kind; attemptFailed = true
                refreshRow()
            }
        }
    }

    private func progress(_ p: Double, token t: Int, name: String) {
        guard token == t, case .downloading(_, let old?)? = phase else { return }
        let pct = Int((min(max(p, 0), 1) * 100).rounded())
        if pct > old { phase = .downloading(name, percent: pct); refreshRow() }
    }

    /// Waits for the work that runs now. For tests.
    func settled() async { await job?.value }

    // MARK: the row

    private func refreshRow() {
        let next: Row
        if let p = phase { next = p }
        else if let a = awaiting, !models.canInstall {
            next = .note("On-device speech for \(a.tongue.englishName) is unavailable. You can still type.")
        } else if let a = awaiting {
            next = attemptFailed || failure == .start ? .failed(a.tongue.englishName) : .needsModel(a.tongue.englishName)
        } else if case .language(let t) = wanted, let f = failure {
            next = f == .notInstalled ? .needsModel(t.englishName) : .failed(t.englishName)
        } else if let n = note {
            switch n {
            case .systemUnknown(let l):
                next = .note("Robin doesn\u{2019}t know \(Tongues.name(of: l)) yet. It listens in English.")
            case .notOffered(let v):
                next = .note("Robin doesn\u{2019}t offer \(Tongues.name(of: v)) yet. It listens in English.")
            }
        } else if !daemonKnows, selected != nil {
            next = .note("Robin\u{2019}s helper is too old for other languages. It listens in English.")
        } else { next = .ready }
        objectWillChange.send()
        if next != row { row = next }
    }
}
