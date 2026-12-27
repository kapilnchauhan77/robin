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
        /// Only default regional English may fetch a model automatically.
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
    /// stays when the new one cannot start and its model is installed. At launch a named locale can fall back to an
    /// installed English model. The result reports when the chosen locale did not start.
    static func steps(wanted: String?, region: String, previous: String?) -> [Step] {
        let explicitEnglish = wanted.flatMap(EnglishVoiceLocale.init(locale:))
        let english = Tongues.canonical(region) == "en-us" ? [region] : [region, "en-US"]
        guard let wanted, !Tongues.isEnglish(wanted) || explicitEnglish != nil else {
            return english.map { Step(locale: $0, mayDownload: true) }
        }
        var out = [Step(locale: wanted, mayDownload: false)]
        if let previous, !previous.isEmpty, Tongues.canonical(previous) != Tongues.canonical(wanted),
           explicitEnglish == nil || Tongues.isEnglish(previous) {
            out.append(Step(locale: previous, mayDownload: false))
            if explicitEnglish == nil { return out }
        }
        let fallbacks = english.filter { locale in
            (explicitEnglish == nil || Tongues.isEnglish(locale)) &&
                !out.contains { Tongues.canonical($0.locale) == Tongues.canonical(locale) }
        }
        return out + fallbacks.map { Step(locale: $0, mayDownload: false) }
    }

    static func run(_ steps: [Step], wanted: String?, installed: (String) async -> Bool,
                    start: (String, Bool) async -> Bool) async -> Outcome {
        let regionalEnglish = wanted == nil || (wanted.map(Tongues.isEnglish) == true && wanted.flatMap(EnglishVoiceLocale.init(locale:)) == nil)
        var first: Why?
        for (i, s) in steps.enumerated() {
            if !s.mayDownload, !(await installed(s.locale)) {
                if i == 0 { first = .notInstalled }
                continue
            }
            if await start(s.locale, s.mayDownload) {
                let isWanted = wanted.map { Tongues.canonical($0) == Tongues.canonical(s.locale) } ?? true
                return Outcome(running: s.locale, why: isWanted || regionalEnglish ? nil : first ?? .start)
            }
            if i == 0 { first = .start }
        }
        return Outcome(running: nil, why: regionalEnglish ? nil : first)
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
        case starting(String)
        /// "Needs Apple's German speech model. Apple doesn't show its size." and Download.
        case needsModel(String)
        /// "Downloading… 42%" and Cancel. `percent` nil: the model is there and starts.
        case downloading(String, percent: Int?)
        /// "Apple's German speech model could not be loaded." with Try again and Use English.
        case failed(String)
        case unavailable(String)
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
    private var englishLocales: Set<EnglishVoiceLocale> = []
    /// The locale that listens. Empty: none.
    private(set) var active = ""
    private(set) var englishLocale = "en-US"
    private var wanted: Wanted = .english
    private var note: VoiceLanguageChoice.Note?
    /// The target the user picked or the file names, whose model is missing, downloads or did not start. `value` is what
    /// `voice_language` becomes when it works.
    private struct Target { var locale: String; var name: String; var value: String }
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
        guard daemonKnows, !tongues.offered.isEmpty || !englishLocales.isEmpty else { return out }
        out.append((value: "system", title: "Same as this Mac"))
        for english in EnglishVoiceLocale.allCases where englishLocales.contains(english) {
            out.append((value: english.rawValue, title: english.title))
        }
        for t in tongues.offered { out.append((value: t.locale, title: t.englishName)) }
        return out
    }

    /// The language whose words Robin hears now: the one that is wanted and runs. nil: English.
    var sayingTongue: Tongue? {
        guard case .language(let t) = wanted, Tongues.canonical(active) == Tongues.canonical(t.locale) else { return nil }
        return t
    }

    /// The locale Robin should listen in. nil: English for the region.
    var wantedLocale: String? { wanted.target?.locale }

    var fallbackDescription: String? {
        let choosing = awaiting.flatMap { EnglishVoiceLocale(locale: $0.locale) }
        let english: EnglishVoiceLocale
        if let choosing { english = choosing }
        else if case .englishLocale(let current) = wanted { english = current }
        else { return nil }
        guard active != english.rawValue else { return nil }
        if active.isEmpty {
            return failure != nil || (choosing != nil && phase == nil) ? "Robin is not listening. You can still type." : nil
        }
        return "Robin is listening in \(Self.localeName(active))."
    }

    static func localeName(_ locale: String) -> String {
        if let english = EnglishVoiceLocale(locale: locale) { return english.title }
        if Tongues.isEnglish(locale) { return Locale(identifier: "en").localizedString(forIdentifier: locale) ?? locale }
        return Tongues.name(of: locale)
    }

    // MARK: what robind and the file say

    /// The value of `voice_language` robind uses, from every `settings_state`. `known`: the state has the key, so robind
    /// has the tables. An older robind does not: it only knows English, so Robin listens in English.
    func setting(_ value: String?, daemonKnows known: Bool, englishLocales: Set<EnglishVoiceLocale> = []) {
        daemonKnows = known
        self.englishLocales = known ? englishLocales : []
        if let a = awaiting, let english = EnglishVoiceLocale(locale: a.value), !self.englishLocales.contains(english) {
            dropPending()
        }
        let value = value.flatMap(EnglishVoiceLocale.init(locale:)).map(\.rawValue) ?? value
        if value != selected {
            selected = value
            // Something else changed the setting (a voice command, the file): what waited for a model is not wanted any more.
            if let a = awaiting, a.value != value { dropPending() }
        }
        evaluate()
    }

    private func evaluate() {
        let c = resolve(selected)
        wanted = daemonKnows ? c.wanted : .english
        note = daemonKnows ? c.note : nil
        let w = wantedLocale
        lock.withLock { spoken = w.map(Tongues.base) ?? "en" }
        if asked == nil || asked! != w {
            failure = nil
            // A quick switch back still needs a fresh start before reporting an exact match.
            if case .englishLocale(let english) = wanted, active == english.rawValue { active = "" }
            asked = .some(w)
            sendSpeech()
            listener?.listen(in: w)
            Task { [self] in
                // Changing the listener must not wait for Apple's asset lookup.
                guard let w, !reserved.contains(w), await models.installed(w),
                      asked == .some(w), !reserved.contains(w), await models.reserve(w) else { return }
                if asked == .some(w) || active == w { noteReserved(w) }
                else if !reserved.contains(w) { await models.release(w) }
            }
        }
        refreshRow()
        sendSpeech()
    }

    private func resolve(_ value: String?) -> VoiceLanguageChoice {
        .resolve(selected: value, tongues: tongues, systemLanguage: systemLanguage, englishLocales: englishLocales)
    }

    private func noteReserved(_ l: String) { if !reserved.contains(l) { reserved.append(l) } }

    // MARK: what the recogniser says

    /// The recogniser started in `locale`, or stopped (empty). `why`: the language that is wanted did not start, and
    /// `locale` is what listens instead.
    func recogniser(running locale: String, why: RecogniserPlan.Why?) {
        let locale = EnglishVoiceLocale(locale: locale)?.rawValue ?? locale
        active = locale
        if locale.isEmpty, why == nil {
            refreshRow()
            return sendSpeech()
        }
        if Tongues.isEnglish(locale) { englishLocale = locale }
        failure = why
        if let target = wanted.target, let why, awaiting == nil, job == nil,
           why == .notInstalled || EnglishVoiceLocale(locale: target.locale) != nil {
            awaiting = Target(locale: target.locale, name: target.name, value: selected ?? target.locale)
        } else if let a = awaiting, job == nil, a.value == selected,
                  EnglishVoiceLocale(locale: a.locale) != nil, locale == a.locale, why == nil {
            dropPending()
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

    func disconnected() {
        if let awaiting, EnglishVoiceLocale(locale: awaiting.locale) != nil {
            if awaiting.value == selected { cancelJob() }
            else { dropPending() }
            refreshRow()
        }
    }

    // MARK: what the user does

    /// A choice of the picker. Nothing is written for a language until its model is here and starts.
    func pick(_ value: String?) {
        let value = value.flatMap(EnglishVoiceLocale.init(locale:)).map(\.rawValue) ?? value
        let choice = resolve(value)
        guard value == nil || (daemonKnows && (value == "system" || choice.wanted.target != nil)) else { return }
        cancelJob()
        awaiting = nil; failure = nil; attemptFailed = false
        // The Mac speaks English, or a language Robin does not offer: "system" is English and says so.
        guard let value, let target = choice.wanted.target else { return writeIfNew(value) }
        let a = Target(locale: target.locale, name: target.name, value: value)
        checkInstalled(a)
    }

    private func checkInstalled(_ a: Target) {
        awaiting = a
        phase = .downloading(a.name, percent: nil)
        refreshRow()
        let mine = token
        Task { [self] in
            let there = await models.installed(a.locale)
            guard token == mine else { return }
            if there { activate(a, install: false) } else { phase = nil; refreshRow() }
        }
    }

    /// Only an explicit Download can fetch a regional English model.
    func download() {
        guard let a = recoveryTarget else { return }
        failure = nil; attemptFailed = false
        activate(a, install: models.canInstall)
    }

    func retry() {
        guard let a = recoveryTarget else { return }
        if EnglishVoiceLocale(locale: a.locale) != nil {
            cancelJob()
            failure = nil; attemptFailed = false
            checkInstalled(a)
        } else { download() }
    }

    private var recoveryTarget: Target? {
        if let awaiting { return awaiting }
        guard case .englishLocale(let english) = wanted else { return nil }
        return Target(locale: english.rawValue, name: english.title, value: english.rawValue)
    }

    func cancel() {
        guard job != nil || phase != nil else { return }
        if let awaiting, awaiting.value != selected, EnglishVoiceLocale(locale: awaiting.locale) != nil {
            dropPending()
        } else {
            cancelJob()
            attemptFailed = false
        }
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
        let t = token, loc = a.locale, name = a.name
        awaiting = a
        phase = .downloading(name, percent: install ? 0 : nil)
        refreshRow()
        job = Task { [self] in
            var kind = RecogniserPlan.Why.start
            do {
                if install, !(await models.installed(loc)) {
                    guard token == t else { return }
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
                if !reserved.contains(loc) {
                    guard await models.reserve(loc) else { throw SpeechModelUnavailable() }
                    guard token == t else {
                        if active == loc || wantedLocale == loc { noteReserved(loc) }
                        else if !reserved.contains(loc) { await models.release(loc) }
                        return
                    }
                }
                noteReserved(loc)
                awaiting = nil; failure = nil; attemptFailed = false; phase = nil; job = nil
                if selected != a.value { write(a.value) } else { asked = nil; evaluate() }
                refreshRow()
            } catch {
                guard token == t else { return }
                log("voice language \(loc) did not \(kind == .notInstalled ? "install" : "start")")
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
            next = EnglishVoiceLocale(locale: a.locale) != nil ? .unavailable(a.name)
                : .note("On-device speech for \(a.name) is unavailable. You can still type.")
        } else if let a = awaiting {
            next = attemptFailed || failure == .start ? .failed(a.name) : .needsModel(a.name)
        } else if let target = wanted.target, let f = failure {
            if !models.canInstall, case .englishLocale = wanted { next = .unavailable(target.name) }
            else { next = f == .notInstalled ? .needsModel(target.name) : .failed(target.name) }
        } else if case .englishLocale(let english) = wanted, active != english.rawValue {
            next = .starting(english.title)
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
