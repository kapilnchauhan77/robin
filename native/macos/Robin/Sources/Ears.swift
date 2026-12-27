import Foundation
import AVFoundation
import Speech

/// Frame energy -> "when did the speaker last go quiet".
final class EnergyTracker: @unchecked Sendable {
    private let lock = NSLock()
    /// The room's own level, and the least it is taken for.
    private static let least = 0.0075
    private var floor = EnergyTracker.least
    private var carry: [Float] = []
    private var lastLoudEndMs: Double?
    private var quietFrames = 0

    /// `arrivalMs` = wall-clock time of the last sample in `p`.
    func feed(_ p: UnsafePointer<Float>, count: Int, rate: Double, arrivalMs: Double) {
        lock.lock(); defer { lock.unlock() }
        let fs = max(1, Int(rate * 0.02))
        var all = carry
        all.append(contentsOf: UnsafeBufferPointer(start: p, count: count))
        let total = all.count
        var k = 0
        while (k + 1) * fs <= total {
            var sum = 0.0
            for i in (k * fs)..<((k + 1) * fs) { let v = Double(all[i]); sum += v * v }
            let rms = (sum / Double(fs)).squareRoot()
            let end = (k + 1) * fs
            let frameEndMs = arrivalMs - Double(total - end) / rate * 1000.0
            // Loud is twice the room's level. That level rises slowly while it is loud, so a steady sound counts as the
            // room after a few seconds, and falls fast at any gap, so speech does not.
            if rms > 2 * floor {
                lastLoudEndMs = frameEndMs
                quietFrames = 0
                floor = min(rms, floor * 1.004)
            } else {
                quietFrames += 1
                floor = max(EnergyTracker.least, rms < floor ? floor * 0.9 + rms * 0.1 : floor * 0.995 + rms * 0.005)
            }
            k += 1
        }
        carry = Array(all[(k * fs)...])
    }

    /// nil while loud frames are still arriving (or before any speech).
    var speechEndMs: Double? {
        lock.lock(); defer { lock.unlock() }
        guard let e = lastLoudEndMs, quietFrames >= 5 else { return nil }
        return e
    }

    func loud(since t: Double) -> Bool {
        lock.lock(); defer { lock.unlock() }
        return lastLoudEndMs.map { $0 > t } ?? false
    }

    /// Forgets the speech heard so far (listening was paused). The room's level stays.
    func reset() {
        lock.lock(); defer { lock.unlock() }
        carry = []; lastLoudEndMs = nil; quietFrames = 0
    }
}

/// When to look at the microphone engine again after an audio change just after its start. Opening the microphone of a
/// Bluetooth headset switches the headset to its call mode, which stops the engine. Left closed for 1.5 s the headset
/// switches back, and the next start only repeats it (22 s without hearing): so look again at once. After
/// `quickTries` in a row without a steady microphone, only the slow look is left.
struct MicSwitch {
    static let earlyS = 1.5
    static let quickS = 0.25
    static let quickTries = 8
    private var tries = 0

    /// `early`: within `earlyS` of the start. Returns the waits, in seconds, after which a stopped engine is rebuilt.
    mutating func changed(early: Bool) -> [Double] {
        guard early else { tries = 0; return [] }
        tries += 1
        return tries <= Self.quickTries ? [Self.quickS, Self.earlyS] : [Self.earlyS]
    }

    static let slowS = 2.0
    private var unsettledTries = 0

    /// The device and the engine report different formats. Returns the wait until the next try: `slowS` once the quick
    /// ones did not help, and then with a new engine, as the old one can keep a stale format.
    mutating func unsettled() -> Double {
        unsettledTries += 1
        return unsettledTries <= Self.quickTries ? Self.quickS : Self.slowS
    }

    mutating func started() { unsettledTries = 0 }

    /// The engine reports the format the device has now. A device that is only just switching has no rate yet.
    static func settled(device: (rate: Double, channels: Int), engine: (rate: Double, channels: Int), anyChannels: Bool) -> Bool {
        device.rate > 0 && device.rate == engine.rate && (anyChannels || device.channels == engine.channels)
    }
}

/// Live mic or test file -> SpeechAnalyzer -> protocol transcript messages.
final class Ears: @unchecked Sendable {
    private let daemon: Daemon?
    let audioFile: String?
    var onStatus: ((String) -> Void)?
    /// Why Robin cannot hear at all, for the mark (at most 40 characters). nil: it can again.
    var onProblem: ((String?) -> Void)?
    /// The sentence that began with "Robin", once it is over (main queue). For the settings window, which keeps the last
    /// one in memory: never logged.
    var onHeard: ((String) -> Void)?
    /// How loud the microphone is, from 0 (a quiet room) to 1, about 15 times a second (main queue). Set only while someone
    /// looks at it: without it nothing is measured. 0 when listening is paused.
    var onLevel: ((Float) -> Void)? {
        get { lock.withLock { levelTo } }
        set { lock.withLock { levelTo = newValue } }
    }

    private let tracker = EnergyTracker()
    private let lock = NSLock()           // guards everything below
    private var levelTo: ((Float) -> Void)?
    private var levelAt = 0.0
    /// The pause between two looks at the microphone permission, cut short by requestMicrophone().
    private var permissionWait: Task<Void, Never>?
    private var paused = false
    private var userPaused = false
    private var reviewPause: UUID?
    private var utterance = 1
    private var lastText = ""
    /// Text the recogniser already finalised inside the current utterance. It commits pieces on its own, sometimes
    /// while the speaker is still talking ("hum" then "actually it comes after…"), and a forced finalise can come
    /// back as two final results. The utterance stays open until the speaker was quiet long enough, so none of that
    /// splits a sentence or a command.
    private var committed = ""
    /// The latest result not final yet.
    private var volatileText = ""
    /// When its first word starts in the audio (seconds). 0: not known.
    private var volatileStart = 0.0
    /// A forced finalise is running for the current utterance: it closes the utterance when it returns.
    private var finalizing = false
    /// The last speech-end time seen, to tell the daemon when speech starts again.
    private var lastEndSeen: Double?
    private var finalizedUtterance = 0
    /// Counts recogniser results with words, to see that nothing new came for a while.
    private var results = 0
    /// Results before this time belong to speech from before a pause. Infinite while the recogniser still finishes it.
    private var dropUntil = 0.0
    private var pauses = 0
    /// What Robin waits for before it can listen (microphone access, the speech model): the status after a resume.
    private var waitingFor: String?
    /// `speech_pause_ms`: how long a plain sentence or a task waits for more before it is sent ([`quietMs`]).
    var pauseMs: Double?
    private struct HeldSpeech {
        let id = UUID()
        let pressed: Double
        let context: Daemon.SpeechContext
        let analyzerStart: Double
        var released: Double?
        var audioEnd: Double?
        var text = ""
        var volatileEnd: Double?
        var finalEnd: Double?
        var legacyGap = false
        var latestVoiceStart: Double?
    }

    private let heldTracker = EnergyTracker()
    private var heldSpeech: HeldSpeech?
    // A cancelled capture stays silent until the corresponding physical key comes up.
    private var talkDown = false
    private var audioAfterHold: Double?
    private var finalizeHeldAnalyzer: (@Sendable (Double) async -> Bool)?

    func talkKey(_ event: TalkKeyEvent) {
        lock.withLock {
            switch event {
            case .press(let time):
                guard !talkDown, time.isFinite, time > 0, time <= nowMs() else { return }
                if heldSpeech != nil { invalidateHeldSpeech() }
                guard canCaptureHeldSpeech(), let context = daemon?.heldSpeechContext else { return }
                talkDown = true
                resetRefinement()
                if usesLegacy { cancelLegacyTurn() }
                else {
                    startOver()
                    forgetAudio()
                    lastText = ""; sentEnd = nil; lastEndSeen = nil
                    utterance += 1
                }
                tracker.reset()
                heldTracker.reset()
                heldSpeech = HeldSpeech(pressed: time, context: context, analyzerStart: given)
            case .release(let time):
                guard talkDown else { return }
                talkDown = false
                audioAfterHold = time.isFinite ? time : nowMs()
                releaseHeldSpeech(at: time)
            case .cancel:
                if talkDown || heldSpeech != nil { audioAfterHold = nowMs() }
                talkDown = false
                invalidateHeldSpeech()
            }
        }
    }

    private func canCaptureHeldSpeech() -> Bool {
        guard !paused, reviewPause == nil, audioFile == nil, !runningLocale.isEmpty else { return false }
        #if ROBIN_COMPATIBILITY_TESTS
        if heldAnalyzerFixture && !usesLegacy { return finalizeHeldAnalyzer != nil }
        #endif
        guard injectedLegacyInput != nil ||
            (flowing && AVCaptureDevice.authorizationStatus(for: .audio) == .authorized) else { return false }
        if usesLegacy { return legacyEnabled && legacyReady && !legacyMicChanging && legacyRecognizer?.ready == true }
        return inputCont != nil && !behind && held == nil && !restartScheduled && nowMs() >= dropUntil &&
            analyzerConnection == daemon?.currentConnection && languageAtStart == languageRevision && finalizeHeldAnalyzer != nil
    }

    // These transitions run under the same lock as audio delivery and recognizer callbacks.
    private func invalidateHeldSpeech() {
        resetRefinement()
        daemon?.cancelHeldSpeech()
        clearHeldSpeech()
    }

    private func clearHeldSpeech() {
        guard heldSpeech != nil else { return }
        heldSpeech = nil
        if usesLegacy { cancelLegacyTurn() }
        else {
            discardAnalyzerThrough = given
            forgetAudio()
            tracker.reset()
        }
    }

    private func releaseHeldSpeech(at time: Double) {
        guard let turn = heldSpeech, let audioEnd = turn.audioEnd, time.isFinite,
              time >= audioEnd, time > turn.pressed, time <= nowMs(), nowMs() <= time + Daemon.heldFinalWindowMs,
              heldTracker.loud(since: turn.pressed), canCaptureHeldSpeech(), turn.context == daemon?.heldSpeechContext else {
            clearHeldSpeech()
            return
        }
        heldSpeech?.released = time
        let id = turn.id
        DispatchQueue.main.asyncAfter(deadline: .now() + max(0, (time + Daemon.heldFinalWindowMs - nowMs()) / 1000)) { [weak self] in
            guard let self else { return }
            lock.withLock { if heldSpeech?.id == id { clearHeldSpeech() } }
        }

        if usesLegacy {
            switch legacyTurn?.state {
            case .capturing?:
                legacyTurn?.state = .ending(time)
                legacyCapture?.finish()
            case .earlyFinal(let fragment)?:
                completeHeldSpeech(Ears.join(turn.text, fragment))
            case .incomplete?:
                clearHeldSpeech()
                daemon?.notHeard()
            case nil:
                completeHeldSpeech(turn.text)
            case .ending?:
                clearHeldSpeech()
            }
            return
        }

        guard let finalizeHeldAnalyzer else { clearHeldSpeech(); return }
        let through = given
        Task { [weak self] in
            let finalized = await finalizeHeldAnalyzer(through)
            // Final results are delivered on the reader task, independently of the finalize call.
            try? await Task.sleep(for: .milliseconds(50))
            while let self {
                let waiting = lock.withLock {
                    guard let current = heldSpeech, current.id == id else { return false }
                    guard finalized, nowMs() <= time + Daemon.heldFinalWindowMs,
                          current.context == daemon?.heldSpeechContext else {
                        clearHeldSpeech()
                        return false
                    }
                    guard current.volatileEnd == nil, let finalEnd = current.finalEnd,
                          let lastVoice = current.latestVoiceStart, finalEnd > lastVoice else { return true }
                    completeHeldSpeech(current.text)
                    return false
                }
                if !waiting { return }
                try? await Task.sleep(for: .milliseconds(10))
            }
        }
    }

    private func completeHeldSpeech(_ text: String) {
        guard let turn = heldSpeech, let end = turn.released else { return }
        let heard = nowMs()
        clearHeldSpeech()
        guard Ears.hasWords(text), heard >= end, heard <= end + Daemon.heldFinalWindowMs,
              canCaptureHeldSpeech(), turn.context == daemon?.heldSpeechContext else { return }
        let id = utterance
        utterance += 1
        log("held transcript u=\(id) words=\(wordCount(text))")
        daemon?.send(tagged(["type": "held_transcript", "utterance": id, "text": text, "final": true,
                            "t_speech_end": end, "t_heard": heard]), speech: turn.context)
    }

    /// The recogniser closes an utterance only after about 1.5 s of quiet. After this much quiet following speech the
    /// analyzer is told to finalise at once, so the final text (which quit needs) arrives soon after the speaker
    /// stops. Not sooner: a finalise freezes the text, and a short pause inside a sentence then locks in words the
    /// recogniser would have corrected from what came next. A wake word with nothing after it waits longer: the command usually follows a short pause.
    private let finalizeAfterMs: Double = Double(ProcessInfo.processInfo.environment["ROBIN_FINALIZE_MS"] ?? "") ?? 600
    /// ROBIN_FINALIZE_MS when it is set: it replaces `speech_pause_ms` (the recorded runs and the benches rely on it).
    private let finalizeEnvMs: Double? = Double(ProcessInfo.processInfo.environment["ROBIN_FINALIZE_MS"] ?? "")
    /// Text of the shape "Robin open Calculator": wake word, verb, a target that is not an unfinished article.
    private let finalizeCommandMs: Double = Double(ProcessInfo.processInfo.environment["ROBIN_FINALIZE_CMD_MS"] ?? "") ?? 400

    /// Quit and close lose unsaved state, so they wait longer for the rest of the sentence. So does a question about
    /// the screen ("Robin, where is the… export button"): cut short, it asks about the wrong thing.
    private let finalizeQuitMs: Double = Double(ProcessInfo.processInfo.environment["ROBIN_FINALIZE_QUIT_MS"] ?? "") ?? 700
    private static let quitVerbs: Set<String> = ["quit", "close", "quick", "quiz"]
    private static let questionWords: Set<String> = [
        "where", "wheres", "show", "point", "what", "whats", "how", "find", "help", "highlight", "circle",
        "read", "summarize", "summarise", "sum", "explain", "describe", "translate", "tell", "who", "whos", "which",
        "when", "why", "is", "are", "any", "do", "did", "check", "look",
    ]
    private static let fillers: Set<String> = ["please", "can", "could", "would", "will", "you", "so", "um", "uh"]

    private static func words(_ text: String) -> [String] {
        text.lowercased().split(whereSeparator: { !$0.isLetter }).map(String.init)
    }
    /// Words after the first wake word, or nil without one. Over-inclusive on purpose (robind decides what counts):
    /// it covers fillers ("Robin, can you quit…") and a wake word in a later sentence ("Okay. Robin, quit…").
    private static func afterWake(_ text: String) -> ArraySlice<String>? {
        let w = words(text)
        guard let i = w.firstIndex(where: { $0 == "robin" || $0 == "robyn" }) else { return nil }
        return w[(i + 1)...]
    }
    /// Any quit or close verb after the wake word.
    static func isQuitShaped(_ text: String) -> Bool {
        afterWake(text)?.contains { quitVerbs.contains($0) } ?? false
    }
    /// The wake word, fillers, then a question word.
    static func isQuestionShaped(_ text: String) -> Bool {
        guard let rest = afterWake(text), let first = rest.first(where: { !fillers.contains($0) }) else { return false }
        return questionWords.contains(first)
    }

    private static let verbs: Set<String> = ["open", "launch", "start", "quit", "close", "quick", "quiz"]
    private static func isCommandShaped(_ text: String) -> Bool {
        var w = text.lowercased().split(whereSeparator: { !$0.isLetter }).map(String.init)
        if let f = w.first, ["hey", "ok", "okay"].contains(f) { w.removeFirst() }
        guard w.count >= 3, w[0] == "robin" || w[0] == "robyn", verbs.contains(w[1]) else { return false }
        return !["the", "a", "an", "to", "my", "please"].contains(w.last!)
    }

    private static func startsWithWake(_ text: String) -> Bool {
        words(text).first { !["hey", "ok", "okay"].contains($0) }.map { $0 == "robin" || $0 == "robyn" } ?? false
    }

    private static func isWakeOnly(_ text: String) -> Bool {
        let w = text.lowercased().split(whereSeparator: { !$0.isLetter }).map(String.init)
        guard let last = w.last, last == "robin" || last == "robyn" else { return false }
        return w.dropLast().allSatisfy { ["hey", "ok", "okay"].contains($0) }
    }
    private var micStartedAt = Date.distantPast
    /// Off by default: with it on, the mic went deaf after the engine restarted itself (20 Dec). ROBIN_VOICE_PROCESSING=1 turns it on.
    private var voiceProcessing = ProcessInfo.processInfo.environment["ROBIN_VOICE_PROCESSING"] == "1"
    private var sentEnd: Double?
    private var flowing = false           // true once a buffer has arrived since the last (re)start
    private var lastRestart = Date.distantPast
    private var restartScheduled = false

    private struct AudioSink {
        let feed: (AVAudioPCMBuffer) -> Void
        let finish: @Sendable () -> Void
    }

    private var stopAnalyzer: (@Sendable () async -> Void)?
    private var finishAnalyzer: (@Sendable () async -> Void)?
    /// Tells the recogniser to finalise what it has. A test puts its own here. nil: no recogniser.
    var forceFinal: (@Sendable () async -> Void)?
    private var discardAnalyzerThrough: Double?
    private var analyzerConnection: Int?
    private let usesLegacy: Bool
    private let legacyRecognizerFor: (String) -> (any LegacySpeechRecognizer)?
    private let injectedLegacyInput: (() -> Void)?
    private var legacyEnabled = false
    private var legacyStarted = false
    private var legacyReady = false
    private var legacyMicChanging = false
    private var legacyConfiguration = 0
    private var legacyRecognizer: (any LegacySpeechRecognizer)?
    private var legacyCapture: (any LegacySpeechCapture)?
    private var legacyTurn: LegacySpeechTurn?
    private var legacyRetryAt = 0.0
    private var legacyID = 0
    private var legacyContext: [String] = []
    /// The words of the languages Robin offers, for the vocabulary of a recogniser in one of them.
    var tongues = Tongues()
    /// What the recogniser listens in has changed (main queue): the locale that runs, empty while none does, and why the
    /// language that is wanted is not the one that runs. The settings window and `speech` follow it.
    var onLanguage: ((String, RecogniserPlan.Why?) -> Void)?
    /// The language the settings ask for. nil: English for the region, as always. Under the lock.
    private var wantedLocale: String?
    /// A start belongs to one selection, including when the setting changes away and back. Under the lock.
    private var languageRevision = 0
    private var languageAtStart: Int?
    /// Only the first automatic download waits for the daemon to report the saved choice.
    private let voiceSettings: (stream: AsyncStream<Void>, continuation: AsyncStream<Void>.Continuation)?
    /// The locale of the recogniser that runs, and the last one that did. Empty: none. Under the lock.
    private var runningLocale = ""
    private var lastRunning: String?
    /// The first recogniser is up: a change of language restarts it. Under the lock.
    private var up = false
    private var inputCont: AudioSink?
    private var reader: Task<Void, Never>?
    private var format: AVAudioFormat?
    private var converter: AVAudioConverter?

    // A recogniser takes 0.5 to 7 s to load the vocabulary, at launch and after its restart. The microphone is open
    // from before that, and what is said meanwhile is kept and worked through first. All under the lock.
    /// The kept audio. nil: the analysis runs and gets the audio at once.
    private var held: [AVAudioPCMBuffer]?
    /// Memory, and an order older than this is no longer expected to run.
    static let heldMaxS = 15.0
    private var heldDropped = 0
    /// Seconds of audio for this recogniser.
    private var given = 0.0
    /// Where the kept audio starts in it. Above 0: this recogniser still works through what was said before a pause, and
    /// gets the audio from after the pause only then.
    private var heldFrom = 0.0
    /// The finalise between the two runs.
    private var goingOn = false
    /// What this recogniser got since the last utterance ended, at most the last 15 s. When it fails, the next one hears it
    /// again: the words of the open sentence can lack the last ones. The times are seconds of its audio.
    private var recent: [AVAudioPCMBuffer] = []
    private var recentFrom = 0.0
    private var openFrom = 0.0
    /// An order was open when the recogniser failed, and starts here in the kept audio. nil once it is sent, or lost.
    private var orderAt: Double?
    /// The time given for a word can be this much early.
    private static let wordSlackS = 0.3
    /// Kept audio is still queued. Speech-end times come from the clock, so for that audio they are seconds old, and a
    /// finalise now cuts in the middle of it, or never returns when no more audio comes: neither is used.
    private var behind = false
    /// The recogniser did not say in time that it is through. Then Robin goes on as usual.
    private var behindUntil = 0.0
    var behindMaxMs = 10_000.0
    /// The utterance that began in kept audio. Its text can still lack the last words when its speech-end time is known
    /// (robind would open "Google" for "Google Chrome"), so only a finalise ends it, and only its final has the time.
    private var keptUtterance = 0
    private var keptSince = 0.0
    /// Words of a result, with their time in the audio (seconds).
    typealias Part = (text: String, start: Double, end: Double)
    /// The words of `committed`.
    private var committedParts: [Part] = []
    /// When the last word of the newest result ended. nil: none in the open utterance.
    private var openEnd: Double?
    /// When the first order to Robin in the open utterance starts, or up to `nameLagS` earlier. A result begins where the
    /// one before it ended, with all the quiet or talk before the name, and one that is not final has no other time.
    private var orderFrom: Double?
    /// "Robin" is in a result about 1 s after it began.
    private static let nameLagS = 3.0
    /// When the last word of `committed` ended.
    private var committedEnd = 0.0
    /// Orders of the kept audio with quiet after them: when they ended, the same in seconds of the audio, and where the
    /// order to Robin in the text starts. Sent once the queue is empty.
    private var ended: [(text: String, at: Double, to: Double, order: Double?)] = []
    private var givenAt = 0.0
    /// Counts recognisers: a late report of an old one is ignored.
    private var recogniser = 0
    private var feeding: Task<Void, Never>?     // the test file

    // Mic engine state lives on micQueue.
    private let micQueue = DispatchQueue(label: "robin.ears.mic")
    private var engine: AVAudioEngine?
    private var configObserver: NSObjectProtocol?
    private var micGeneration = 0
    private var micDeferred = false
    private var micSwitch = MicSwitch()     // under the lock
    /// The tap is on an engine built for the current device. False: starting the engine alone would hear nothing.
    private var micReady = false

    private let traceTiming = ProcessInfo.processInfo.environment["ROBIN_TRACE"] == "1"
    private static let refinementWindowMs = 800.0
    private let refinementBackend: SpeechRefinementBackend?
    private var refinementNames: [String]
    private var voiceAccuracy: VoiceAccuracy?
    private var inspectRefinement = false
    private var refinementCheck: Task<Void, Never>?
    private var checkedRefinementLocale: String?
    private var refinementState: SpeechRefinementStatus = .waiting
    private var refinementAudioFrom = 0.0
    private var refinementGivenAt = 0.0
    private var refinementNeedsWordAfter: Double?
    private var refinementFirstWord: Double?
    private var refinementLastWord: Double?
    private var preparedRefinement: Task<SpeechRefinementBackend.Prepared, any Error>?
    private var refinementWork: Task<Void, Never>?
    private var refinementDelivery: Task<Void, Never>?
    private var refinementTimer: Task<Void, Never>?
    private var attemptedRefinementEnd: Double?
    private struct Refinement: Sendable {
        let id = UUID()
        let utterance: Int
        let locale: String
        let context: Daemon.SpeechContext
        let end: Double
        let audio: Range<Double>
        var candidate: String?
        var final: (text: String, heard: Double)?
    }
    private var refinement: Refinement?
    var onRefinementStatus: ((SpeechRefinementStatus) -> Void)?
    var refinementStatus: SpeechRefinementStatus { lock.withLock { refinementState } }

    init(daemon: Daemon, audioFile: String?, usesLegacy: Bool = false,
         legacyRecognizerFor: @escaping (String) -> (any LegacySpeechRecognizer)? = AppleLegacyRecognizer.init,
         injectedLegacyInput: (() -> Void)? = nil, waitForVoiceSettings: Bool = false,
         refinementBackend: SpeechRefinementBackend? = .installedApple, refinementNames: [String] = []) {
        self.daemon = daemon
        self.audioFile = audioFile
        self.usesLegacy = usesLegacy || !SpeechBackend.usesAnalyzer
        self.legacyRecognizerFor = legacyRecognizerFor
        self.injectedLegacyInput = injectedLegacyInput
        self.refinementBackend = refinementBackend
        self.refinementNames = refinementNames
        voiceSettings = waitForVoiceSettings ? AsyncStream<Void>.makeStream() : nil
    }

    func start() { Task { await run() } }

    func voiceSettingsReceived() { voiceSettings?.continuation.finish() }

    /// macOS asks for the microphone. Only a press on "Allow microphone" calls this, never Robin on its own. After a yes
    /// Robin starts to listen at once.
    func requestMicrophone() {
        Task { [self] in
            let ok = await AVCaptureDevice.requestAccess(for: .audio)
            log("microphone asked ok=\(ok)")
            if ok { lock.withLock { permissionWait }?.cancel() }
        }
    }

    func setPaused(_ p: Bool) {
        lock.lock()
        userPaused = p
        guard reviewPause == nil else { lock.unlock(); return }
        applyPause(p)
    }

    func claimReviewMic(_ id: UUID) -> Bool {
        lock.lock()
        guard !paused, audioFile == nil else { lock.unlock(); return false }
        reviewPause = id
        applyPause(true, stopEngine: true)
        return true
    }

    func reviewMicIsPaused(_ id: UUID) async -> Bool {
        await withCheckedContinuation { reply in
            micQueue.async { [self] in
                let ownsPause = lock.withLock { paused && reviewPause == id }
                reply.resume(returning: ownsPause && engine?.isRunning != true)
            }
        }
    }

    func releaseReviewMic(_ id: UUID) {
        lock.lock()
        guard reviewPause == id else { lock.unlock(); return }
        reviewPause = nil
        guard !userPaused else { lock.unlock(); return }
        applyPause(false)
    }

    // Called with the lock held. Enqueue the engine transition before another caller can change the pause.
    private func applyPause(_ p: Bool, stopEngine: Bool = false) {
        paused = p
        let waiting = waitingFor
        if p {
            if usesLegacy {
                cancelLegacyTurn()
            } else {
                discardAnalyzerThrough = given
            }
            dropOpenUtterance()
        } else {
            flowing = false
            if dropUntil == .infinity {
                // A finalise that never returns must not keep Robin deaf.
                if !behind { dropUntil = nowMs() + 1000 }
                // It has not begun yet: what is said from now on waits for it.
                else if held == nil { held = []; heldFrom = given; heldDropped = 0; keptUtterance = utterance; keptSince = nowMs() }
            }
        }
        micQueue.async { [self] in
            if p {
                if stopEngine { engine?.stop() } else { engine?.pause() }
                return
            }
            guard !isPaused else { return }
            guard canConfigureMic() else { return }
            if micDeferred { rebuildMic(); return }
            guard let e = engine else { return }
            guard micReady else { scheduleMicRebuild(); return }
            do { try e.start() } catch { log("resume failed: \(error.localizedDescription)"); scheduleMicRebuild() }
        }
        lock.unlock()
        if p { sendLevel(0); onStatus?("Paused") }
        else { onStatus?(audioFile != nil ? "Listening (test audio)" : waiting ?? "Starting microphone") }
    }

    /// Paused: what was being said is not acted on, now or after the resume. Under the lock.
    private func dropOpenUtterance() {
        invalidateHeldSpeech()
        committed = ""; volatileText = ""; lastText = ""; ended = []
        lastEndSeen = nil; sentEnd = nil; finalizing = false
        utterance += 1
        tracker.reset()
        pauses += 1
        // Not analysed yet: thrown away.
        if held != nil { held = []; given = heldFrom }
        forgetAudio()
        if behind {
            keptUtterance = utterance
            // The finalise waits for `caughtUp`.
            if held == nil { dropUntil = .infinity }
            return
        }
        finaliseDropped()
    }

    /// The next recogniser does not hear again what came before. Under the lock.
    private func forgetAudio() {
        recent = []; recentFrom = given; openFrom = given
        committedParts = []; openEnd = nil; orderFrom = nil; orderAt = nil
    }

    /// Results until this finalise returns are from before the pause. Under the lock.
    private func finaliseDropped() {
        guard let forceFinal, !usesLegacy else { return }
        let n = pauses
        dropUntil = paused ? .infinity : nowMs() + 1000
        Task { [self] in
            await forceFinal()
            // Its last result can come some ms after it returns.
            lock.withLock { if pauses == n { dropUntil = nowMs() + 50 } }
        }
    }

    /// The menu keeps saying "Paused" while paused, whatever the microphone or the model does.
    private func status(_ s: String) { if !isPaused { onStatus?(s) } }

    /// Audio comes in. Until the kept audio is worked through, answers take longer.
    private func listening() {
        let s: String? = lock.withLock {
            guard flowing, waitingFor == nil else { return nil }
            return behind || (usesLegacy ? !legacyReady : stopAnalyzer == nil) ? "Listening, still loading" : "Listening"
        }
        if let s { status(s) }
    }

    /// Robin cannot hear until this is solved.
    private func wait(for s: String) {
        lock.withLock { waitingFor = s }
        status(s)
        onProblem?(s)
    }
    private func waitOver() {
        if lock.withLock({ let w = waitingFor; waitingFor = nil; return w != nil }) { onProblem?(nil) }
    }
    var isPaused: Bool { lock.lock(); defer { lock.unlock() }; return paused }

    private func run() async {
        if audioFile == nil && injectedLegacyInput == nil {
            // Never asked, or refused: the settings window offers the button for each.
            if AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
                log("microphone not allowed")
                wait(for: "Microphone access needed")
                while AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
                    let t = Task<Void, Never> { try? await Task.sleep(for: .seconds(3)) }
                    lock.withLock { permissionWait = t }
                    await t.value
                }
                log("microphone allowed")
                lock.withLock { waitingFor = nil }
                onProblem?(nil)
            }
        }
        if usesLegacy {
            lock.withLock { legacyStarted = true }
            refreshLegacy()
        } else if #available(macOS 26, *) {
            await runAnalyzer()
        }
    }

    @available(macOS 26, *)
    private func runAnalyzer() async {
        var pause = 5.0
        while !(await prepareAnalyzer()) {
            if audioFile != nil { return }
            wait(for: "Speech model unavailable, retrying")
            try? await Task.sleep(for: .seconds(pause))
            pause = min(pause * 2, 60)
        }
        waitOver()
        followLanguage()
        if audioFile != nil {
            onStatus?("Listening (test audio)")
            await feeding?.value
            let (c, finish, r) = lock.withLock { (inputCont, finishAnalyzer, reader) }
            c?.finish()
            await finish?()
            await r?.value
            lock.withLock { close(end: tracker.speechEndMs, heard: nowMs()) }
        } else { listening() }
    }

    func daemonConnectionChanged() {
        configureRefinement(nil, checkAvailability: false)
        if usesLegacy {
            lock.withLock { invalidateHeldSpeech(); cancelLegacyTurn() }
        } else if #available(macOS 26, *) {
            let restart = lock.withLock {
                guard stopAnalyzer != nil, analyzerConnection != daemon?.currentConnection else { return false }
                dropOpenUtterance()
                recogniser += 1
                return true
            }
            if restart { scheduleAnalyzerRestart(urgent: true) }
        }
    }

    func enableLegacySpeech(_ enabled: Bool) {
        lock.withLock { legacyEnabled = enabled }
        refreshLegacy()
    }

    /// Re-evaluate the explicitly authorized local route. No Apple permission prompt originates here.
    private func refreshLegacy(retryAfterMicRebuild: Bool = false) {
        if retryAfterMicRebuild && !canRunLegacyMic() { return }
        let info: (Int, String?, String?)? = lock.withLock {
            guard legacyStarted else { return nil }
            if retryAfterMicRebuild {
                guard !paused, reviewPause == nil, legacyEnabled, legacyReady, needsEnglishRetry() else { return nil }
            }
            invalidateHeldSpeech()
            cancelLegacyTurn()
            legacyReady = false
            legacyRecognizer = nil
            runningLocale = ""
            up = false
            legacyConfiguration += 1
            return (legacyConfiguration, wantedLocale, lastRunning)
        }
        guard let (id, wanted, previous) = info else { return }
        let allowed = lock.withLock { legacyEnabled }
        var chosen: (any LegacySpeechRecognizer)?
        var why: RecogniserPlan.Why?
        if allowed {
            let region = Locale.current.region.map { Locale(languageCode: .english, languageRegion: $0).identifier(.bcp47) } ?? "en-US"
            for step in RecogniserPlan.steps(wanted: wanted, region: region, previous: previous) {
                guard Tongues.isEnglish(step.locale) || tongues.offered(locale: step.locale) != nil else { continue }
                if let recognizer = legacyRecognizerFor(step.locale), recognizer.ready,
                   Tongues.canonical(recognizer.locale.identifier(.bcp47)) == Tongues.canonical(step.locale) {
                    chosen = recognizer
                    break
                }
            }
            if let wanted, Tongues.canonical(chosen?.locale.identifier(.bcp47) ?? "") != Tongues.canonical(wanted) {
                why = .notInstalled
            }
        } else if wanted.flatMap(EnglishVoiceLocale.init(locale:)) != nil {
            why = .notInstalled
        }
        let locale = chosen?.locale.identifier(.bcp47) ?? ""
        let context = chosen == nil ? [] : Vocabulary.phrases(for: tongues.offered(locale: locale))
        let accepted = lock.withLock {
            guard legacyConfiguration == id else { return false }
            legacyRecognizer = chosen
            legacyContext = context
            return true
        }
        guard accepted else { return }
        let reason = why
        DispatchQueue.main.async { [self] in
            guard lock.withLock({ legacyConfiguration == id }) else { return }
            onLanguage?("", locale.isEmpty && wanted.flatMap(EnglishVoiceLocale.init(locale:)) != nil ? reason : nil)
            guard let fmt = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1), !locale.isEmpty else {
                micQueue.async { [self] in
                    if !lock.withLock({ legacyReady }) { engine?.pause() }
                }
                wait(for: allowed ? "On-device speech unavailable. You can still type." : "Allow Speech Recognition in Settings, or type in the bar.")
                return
            }
            // Publish the active locale before admitting audio for it.
            onLanguage?(locale, reason)
            let ready = lock.withLock {
                guard legacyConfiguration == id else { return false }
                format = fmt
                runningLocale = locale; lastRunning = locale
                legacyReady = true; up = true; flowing = false
                return true
            }
            guard ready else { return }
            waitOver()
            if let injectedLegacyInput { injectedLegacyInput(); return }
            openAudio(fmt)
            if let feeding {
                Task { [self] in
                    await feeding.value
                    lock.withLock { endLegacyTurnIfNeeded(nowMs(), force: true) }
                }
            }
            micQueue.async { [self] in
                guard !isPaused, !micDeferred, micReady, canRunLegacyMic(), let engine, !engine.isRunning else { return }
                do { try engine.start() } catch { scheduleMicRebuild() }
            }
        }
    }

    /// All turn operations run under the Ears lock, including synthetic and Apple callbacks.
    private func cancelLegacyTurn() {
        legacyID += 1
        legacyTurn = nil
        legacyCapture?.cancel()
        legacyCapture = nil
        tracker.reset()
    }

    private func feedLegacy(_ buffer: AVAudioPCMBuffer) {
        guard !legacyMicChanging, legacyReady, let recognizer = legacyRecognizer else { return }
        let now = nowMs()
        guard daemon?.voiceInRoom != true, let context = daemon?.speechContext else {
            if legacyTurn != nil { cancelLegacyTurn() }
            return
        }
        if let turn = legacyTurn {
            if turn.context != context { cancelLegacyTurn(); return }
            if case .capturing = turn.state, now - turn.started > 30_000 { cancelLegacyTurn(); return }
        } else {
            guard now >= legacyRetryAt, tracker.loud(since: now - seconds(buffer) * 1000 - 80) else { return }
            guard recognizer.ready else {
                legacyReady = false
                DispatchQueue.main.async { self.refreshLegacy() }
                return
            }
            startLegacyCapture(recognizer, context: context, at: now)
        }
        appendLegacy(buffer, at: now)
    }

    private func startLegacyCapture(_ recognizer: any LegacySpeechRecognizer, context: Daemon.SpeechContext, at time: Double) {
        legacyID += 1
        let id = legacyID
        legacyTurn = LegacySpeechTurn(id: id, context: context, started: time)
        legacyCapture = recognizer.capture(context: legacyContext) { [weak self] text, final, failure in
            self?.receiveLegacy(id: id, text: text, final: final, failure: failure)
        }
    }

    private func appendLegacy(_ buffer: AVAudioPCMBuffer, at time: Double) {
        if case .capturing? = legacyTurn?.state {
            legacyTurn?.appendedAt = time
            legacyCapture?.append(buffer)
        }
    }

    private func feedHeldLegacy(_ buffer: AVAudioPCMBuffer, end: Double, loud: Bool) {
        guard let recognizer = legacyRecognizer, let context = daemon?.speechContext else { return }
        if case .earlyFinal(let fragment)? = legacyTurn?.state {
            if heldTracker.speechEndMs != nil { heldSpeech?.legacyGap = true }
            guard loud else { return }
            guard heldSpeech?.legacyGap == true else {
                legacyTurn?.state = .incomplete
                return
            }
            let prefix = heldSpeech?.text ?? ""
            heldSpeech?.text = Ears.join(prefix, fragment)
            heldSpeech?.legacyGap = false
            startLegacyCapture(recognizer, context: context, at: end)
        } else if legacyTurn == nil {
            guard loud, nowMs() >= legacyRetryAt else { return }
            startLegacyCapture(recognizer, context: context, at: end)
        }
        appendLegacy(buffer, at: end)
    }

    private func endLegacyTurnIfNeeded(_ end: Double?, force: Bool = false) {
        guard !paused, let turn = legacyTurn else { return }
        let now = nowMs()
        var state = turn.state
        if case .earlyFinal = state, tracker.loud(since: turn.appendedAt) || now - turn.started > 30_000 {
            // The task is already closed. Discard the prefix and keep this turn until the speaker stops.
            state = .incomplete
            legacyTurn?.state = state
        }
        if case .ending(let endpoint) = state, tracker.loud(since: endpoint) {
            // The closed request missed these words. Keep tracking the resumed speech until we can ask for a retry.
            state = .incomplete
            legacyTurn?.state = state
            legacyCapture?.cancel()
            legacyCapture = nil
        }
        guard let endpoint = end ?? (force ? now : nil) else { return }
        let quietMs: Double
        switch state {
        case .capturing: quietMs = finalizeMs(turn.partial)
        case .earlyFinal(let text): quietMs = finalizeMs(text)
        case .incomplete: quietMs = Ears.longestQuietMs
        case .ending: return
        }
        guard force || now - endpoint >= quietMs else { return }
        guard legacyEnabled, turn.context == daemon?.speechContext, daemon?.voiceInRoom != true else {
            cancelLegacyTurn()
            return
        }
        switch state {
        case .capturing:
            legacyTurn?.state = .ending(endpoint)
            legacyCapture?.finish()
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
                guard let self else { return }
                lock.withLock {
                    if legacyTurn?.id == turn.id, case .ending? = legacyTurn?.state { cancelLegacyTurn() }
                }
            }
        case .earlyFinal(let text):
            finishLegacyTurn(turn, text: text, end: endpoint)
        case .incomplete:
            finishLegacyTurn(turn, text: "", end: endpoint, askAgain: true)
        case .ending:
            break
        }
    }

    private func finishLegacyTurn(_ turn: LegacySpeechTurn, text: String, end: Double, askAgain: Bool = false) {
        legacyTurn = nil; legacyCapture = nil
        tracker.reset()
        guard legacyEnabled, legacyRecognizer?.ready == true, daemon?.voiceInRoom != true,
              turn.context == daemon?.speechContext,
              audioFile != nil || injectedLegacyInput != nil ||
                  AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { return }
        if askAgain { daemon?.notHeard() }
        else if Ears.hasWords(text) { sendFinal(text, end: end, heard: nowMs(), to: 0, speech: turn.context) }
    }

    private func receiveLegacy(id: Int, text: String, final: Bool, failure: LegacySpeechFailure?) {
        lock.withLock {
            guard !paused, legacyCapture != nil, let turn = legacyTurn, turn.id == id,
                  turn.context == daemon?.speechContext else { return }
            if let held = heldSpeech {
                guard held.context == daemon?.heldSpeechContext else { clearHeldSpeech(); return }
                if failure == nil {
                    if final {
                        let fragment = text.trimmingCharacters(in: .whitespacesAndNewlines)
                        switch turn.state {
                        case .ending:
                            if Ears.hasWords(fragment) { completeHeldSpeech(Ears.join(held.text, fragment)) }
                            else { clearHeldSpeech() }
                        case .capturing:
                            legacyCapture = nil
                            legacyTurn?.state = Ears.hasWords(fragment) ? .earlyFinal(fragment) : .incomplete
                            heldSpeech?.legacyGap = heldTracker.speechEndMs != nil
                        case .earlyFinal, .incomplete:
                            break
                        }
                    }
                    return
                }
                clearHeldSpeech()
            }
            if let failure {
                cancelLegacyTurn()
                if case .unavailable = failure {
                    legacyConfiguration += 1
                    legacyReady = false
                    runningLocale = ""
                    let configuration = legacyConfiguration
                    let explicitEnglish = wantedLocale.flatMap(EnglishVoiceLocale.init(locale:)) != nil
                    DispatchQueue.main.async { [self] in
                        guard lock.withLock({ legacyConfiguration == configuration }) else { return }
                        onLanguage?("", explicitEnglish ? .start : nil)
                        wait(for: "On-device speech unavailable. You can still type.")
                    }
                    micQueue.async { [self] in
                        if lock.withLock({ legacyConfiguration == configuration }) { engine?.pause() }
                    }
                } else {
                    legacyRetryAt = nowMs() + 1000
                }
                return
            }
            guard final else {
                if case .capturing = turn.state { legacyTurn?.partial = text }
                return
            }
            let full = text.trimmingCharacters(in: .whitespacesAndNewlines)
            switch turn.state {
            case .ending(let end):
                finishLegacyTurn(turn, text: full, end: end)
            case .capturing:
                legacyCapture = nil
                legacyTurn?.partial = ""
                legacyTurn?.state = Ears.hasWords(full) ? .earlyFinal(full) : .incomplete
            case .earlyFinal, .incomplete:
                break
            }
        }
    }

    // MARK: analyzer

    private func isInstalled(_ loc: Locale, _ set: Set<Locale>) -> Bool {
        set.contains { $0.identifier(.bcp47) == loc.identifier(.bcp47) }
    }

    /// English for the region set in System Settings (en-IN for India, en-GB for the UK) when the recogniser has
    /// it, else en-US. ROBIN_LOCALE overrides (e.g. "en-US").
    @available(macOS 26, *)
    private func speechLocale() async -> Locale {
        let us = Locale(identifier: "en-US")
        if let s = ProcessInfo.processInfo.environment["ROBIN_LOCALE"], !s.isEmpty { return Locale(identifier: s) }
        guard let region = Locale.current.region else { return us }
        let want = Locale(languageCode: .english, languageRegion: region)
        let supported = await DictationTranscriber.supportedLocales
        return supported.first { $0.identifier(.bcp47) == want.identifier(.bcp47) } ?? us
    }

    /// Is the model of this locale on this Mac? Nothing is fetched.
    @available(macOS 26, *)
    private func isInstalledNow(_ loc: String) async -> Bool {
        isInstalled(Locale(identifier: loc), Set(await DictationTranscriber.installedLocales))
    }

    /// Picks the recogniser: the language that is set when its model is here, else the one that listened until now, said
    /// aloud (`onLanguage`) and never silently. English for the region, then en-US, when English is set. Builds analyzer and
    /// reader and keeps them on self.
    @available(macOS 26, *)
    private func prepareAnalyzer() async -> Bool {
        while true {
            let (wanted, previous, revision) = lock.withLock {
                languageAtStart = languageRevision
                return (wantedLocale, lastRunning, languageRevision)
            }
            let region = (await speechLocale()).identifier(.bcp47)
            let steps = RecogniserPlan.steps(wanted: wanted, region: region, previous: previous)
            let out = await RecogniserPlan.run(steps, wanted: wanted, installed: {
                guard self.isCurrentLanguage(revision) else { return false }
                return await self.isInstalledNow($0)
            }, start: { await self.prepareAnalyzer(Locale(identifier: $0), mayDownload: $1, revision: revision) })
            let current = lock.withLock {
                guard languageRevision == revision else { return false }
                if let running = out.running { lastRunning = running; up = true }
                return true
            }
            if !current {
                // A start that already attached a stream will be replaced by the normal restart path.
                if out.running != nil { return true }
                continue
            }
            if out.running != nil || out.why != nil {
                DispatchQueue.main.async {
                    guard self.isCurrentLanguage(revision) else { return }
                    self.onLanguage?(out.running ?? "", out.why)
                }
            }
            return out.running != nil
        }
    }

    private func isCurrentLanguage(_ revision: Int) -> Bool {
        lock.withLock { languageRevision == revision }
    }

    /// The language was changed while a recogniser was loading, or before the first one was up: another restart.
    @available(macOS 26, *)
    private func followLanguage() {
        let again = lock.withLock { languageAtStart != languageRevision }
        if again { scheduleAnalyzerRestart(urgent: true) }
        else { daemonConnectionChanged() }
    }

    /// The language to listen in (docs/PROTOCOL.md, "Voice language"). nil: English for the region. The recogniser starts again
    /// with the model that is there: nothing is downloaded.
    func listenIn(_ locale: String?) {
        let restart = lock.withLock { () -> Bool in
            let same = wantedLocale == locale
            wantedLocale = locale
            if !same {
                languageRevision += 1
                if usesLegacy {
                    invalidateHeldSpeech()
                    legacyConfiguration += 1
                    legacyReady = false
                    cancelLegacyTurn()
                } else {
                    dropOpenUtterance()
                    checkRefinement()
                }
            }
            // The same language asked for again restarts when it is not what runs: its model was not there, and now it is.
            let runs = locale.map { Tongues.canonical($0) == Tongues.canonical(runningLocale) } ?? Tongues.isEnglish(runningLocale)
            return up && !(same && runs)
        }
        if usesLegacy {
            if restart || lock.withLock({ !legacyReady }) { refreshLegacy() }
        } else if #available(macOS 26, *), restart { scheduleAnalyzerRestart(urgent: true) }
    }

    @available(macOS 26, *)
    private func prepareAnalyzer(_ loc: Locale, mayDownload: Bool, revision: Int) async -> Bool {
        guard isCurrentLanguage(revision) else { return false }
        log("speech locale \(loc.identifier(.bcp47))")
        // DictationTranscriber, not SpeechTranscriber: only it honours AnalysisContext.contextualStrings
        // (measured: "Excalidraw" heard as "Excalidra"/"Excalibur" by SpeechTranscriber with or without context).
        let tr = Self.dictationTranscriber(loc)
        let installed = await DictationTranscriber.installedLocales
        do {
            if let req = try await AssetInventory.assetInstallationRequest(supporting: [tr]) {
                log("speech model download needed (installed=\(isInstalled(loc, Set(installed))))")
                guard mayDownload else { return false }
                if let voiceSettings {
                    var settings = voiceSettings.stream.makeAsyncIterator()
                    _ = await settings.next()
                }
                guard isCurrentLanguage(revision) else { return false }
                let s = "Downloading speech model\u{2026}"
                if audioFile == nil { wait(for: s) } else { status(s) }
                try await req.downloadAndInstall()
            }
        } catch {
            log("speech assets failed: \(error.localizedDescription)")
            status("Speech model unavailable")
            return false
        }
        guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [tr]) else {
            log("no analyzer format"); status("Speech model unavailable"); return false
        }
        let kept = lock.withLock { () -> Int? in
            guard languageRevision == revision else { return nil }
            // Audio kept since the last recogniser failed is for this one.
            let same = format == fmt
            discardAnalyzerThrough = nil
            analyzerConnection = daemon?.currentConnection
            format = fmt
            // The tap converter depends on the format: `openAudio` builds it again.
            if !same { converter = nil }
            // The recogniser that runs is this one from here on: results of an older one in another language are dropped.
            runningLocale = loc.identifier(.bcp47)
            return keepAudio(goOn: same && held != nil)
        }
        guard let kept else { return false }
        openAudio(fmt)
        // High priority: the forced finalise takes 53 ms instead of 85 (p50), and far less when the Mac is busy. Its result
        // is then more often still on its way when it returns: see `speechEndChanged`.
        let an = Self.streamingAnalyzer(tr)
        // Load the model now, so the first command after launch is not slow.
        do { try await an.prepareToAnalyze(in: fmt) } catch {
            log("analyzer prepare failed")
            if !mayDownload, EnglishVoiceLocale(locale: loc.identifier(.bcp47)) != nil {
                await an.cancelAndFinishNow()
                return false
            }
        }
        let language = tongues.offered(locale: loc.identifier(.bcp47))
        let context = Vocabulary.context(language: language)
        do { try await an.setContext(context) }
        catch { log("vocabulary context failed") }
        // The end of this range is the audio the analyzer has taken, also in silence, when no results come.
        await an.setVolatileRangeChangedHandler { [weak self] range, _, _ in self?.took(range.end.seconds, by: kept) }
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        guard isCurrentLanguage(revision) else { await an.cancelAndFinishNow(); return false }
        do { try await an.start(inputSequence: stream) }
        catch {
            log("analyzer start failed: \(error.localizedDescription)"); status("Speech model unavailable")
            lock.withLock {
                runningLocale = ""
                checkRefinement()
            }
            return false
        }

        let live = audioFile == nil
        let task = Task { [self] in
            var failed = false
            let spoken = loc.identifier(.bcp47)
            do {
                try await Self.readDictation(tr) { text, final, parts in
                    self.handle(text, final: final, parts: parts, from: spoken, recognizerID: kept)
                }
            }
            catch { failed = true; log("speech results failed") }
            if live, !Task.isCancelled, recogniserFailed(only: kept) {
                if !failed { log("results stream ended unexpectedly") }
                status("Speech recognition stopped")
                scheduleAnalyzerRestart()
            }
        }
        let accepted = lock.withLock {
            guard languageRevision == revision else { return false }
            stopAnalyzer = { await an.cancelAndFinishNow() }
            finishAnalyzer = { try? await an.finalizeAndFinishThroughEndOfInput() }
            forceFinal = { try? await an.finalize(through: nil) }
            let sampleRate = CMTimeScale(fmt.sampleRate)
            finalizeHeldAnalyzer = { through in
                do {
                    try await an.finalize(through: CMTime(seconds: through, preferredTimescale: sampleRate))
                    return true
                } catch { return false }
            }
            reader = task
            refinementNames = context.contextualStrings[.general] ?? []
            release(to: cont)
            checkRefinement()
            return true
        }
        if !accepted {
            cont.finish()
            task.cancel()
            await an.cancelAndFinishNow()
        }
        return accepted
    }

    // MARK: audio kept while the recogniser loads

    /// A new recogniser is loading: keep the audio for it. `goOn`: with what is kept already. Returns its number. Under
    /// the lock.
    func keepAudio(goOn: Bool = false) -> Int {
        if !goOn {
            if orderAt != nil { loseOrder() }
            held = []; heldDropped = 0; given = 0; heldFrom = 0; behind = true
            keptUtterance = utterance; keptSince = nowMs()
            forgetAudio()
            startOver()
        }
        resetRefinement()
        recogniser += 1
        return recogniser
    }

    /// Nothing recognised so far counts, and the audio time starts again at 0. Under the lock.
    private func startOver() {
        committed = ""; volatileText = ""; ended = []; committedEnd = 0
        finalizing = false; finalizedUtterance = 0      // a finalise of the old one ends nothing here
        goingOn = false
        results += 1
    }

    /// The recogniser ended by itself. From now on the audio is kept for the next one, with that of the open utterance.
    @discardableResult
    func recogniserFailed(only id: Int? = nil) -> Bool {
        lock.lock(); defer { lock.unlock() }
        if let id, id != recogniser { return false }
        invalidateHeldSpeech()
        recogniser += 1
        inputCont?.finish(); inputCont = nil
        var order: Double?
        if held == nil {
            // An utterance can have ended since the last audio came: the next recogniser must not hear it, or it is sent twice.
            trimRecent()
            let heard = ended.compactMap(\.order).first ?? orderFrom
            if let at = [orderAt, heard].compactMap({ $0 }).min() { order = at - recentFrom }
            else if Ears.toRobin(Ears.join(committed, volatileText)) != nil { order = openFrom - recentFrom }
            held = recent; heldFrom = recentFrom; heldDropped = 0
        }
        given -= heldFrom; heldFrom = 0; behind = true
        keptUtterance = utterance; keptSince = nowMs() - given * 1000
        forgetAudio()
        startOver()
        orderAt = order
        if let order, order < -Ears.wordSlackS { loseOrder() }
        return true
    }

    /// The start of the order is no longer in the kept audio. The rest is no order, so nothing of it is sent, and the user
    /// is told. Under the lock.
    private func loseOrder() {
        log("open order lost")
        held = []; given = heldFrom
        forgetAudio()
        if daemon?.acted(on: utterance) != true { daemon?.notHeard() }
        utterance += 1; lastText = ""; sentEnd = nil
        keptUtterance = utterance; keptSince = nowMs()
    }

    /// `text` as it may be sent after a recogniser failed in the middle of an order. The next one can hear that order
    /// without "Robin", or not at all. robind would run some of those (it has the name from before) and stay silent on the
    /// others, so nothing is sent and the user is told, unless robind ran the order on a pause already. `to`: where the
    /// text ends in the audio. Before the order it is other talk. Under the lock.
    private func wholeOrder(_ text: String, to: Double?) -> String {
        guard let at = orderAt, Ears.toRobin(text) != nil || to ?? .infinity > at + Ears.wordSlackS else { return text }
        orderAt = nil
        if Ears.toRobin(text) != nil || daemon?.acted(on: utterance) == true { return text }
        daemon?.notHeard()
        return ""
    }

    /// Opens the microphone (or starts the test file). After a restart of the recogniser it is open already.
    private func openAudio(_ fmt: AVAudioFormat) {
        if let f = audioFile {
            if feeding == nil { feeding = Task { [self] in await feedFile(f, fmt: fmt) } }
            return
        }
        micQueue.async { [self] in
            guard canConfigureMic() else { return }
            if usesLegacy && (micDeferred || (engine != nil && !micReady)) { rebuildMic(); return }
            if engine != nil { rebuildConverter(); return }
            status("Starting microphone")
            startMic()
        }
    }

    /// The analysis runs: it gets the kept audio first. Under the lock.
    @available(macOS 26, *)
    func release(to cont: AsyncStream<AnalyzerInput>.Continuation) {
        release(to: AudioSink(feed: { cont.yield(AnalyzerInput(buffer: $0)) }, finish: { cont.finish() }))
    }

    private func release(to cont: AudioSink) {
        recent = held ?? []; recentFrom = heldFrom; openFrom = heldFrom
        for b in recent { cont.feed(b) }
        log("recogniser started, \(Int((given - heldFrom) * 1000)) ms of audio kept, \(heldDropped) pieces dropped")
        held = nil; inputCont = cont; dropUntil = 0
        behindUntil = nowMs() + behindMaxMs
        if recent.isEmpty { caughtUp() }
    }

    /// Recogniser `n` has taken `s` seconds of audio. All of it, not nearly all: with one piece still queued a finalise
    /// waits for the next audio, and after a pause none comes.
    func took(_ s: Double, by n: Int) {
        lock.lock(); defer { lock.unlock() }
        if behind && inputCont != nil && n == recogniser && s > (held == nil ? given : heldFrom) - 0.01 { workedThrough() }
    }

    /// Under the lock.
    private func workedThrough() {
        if held == nil { return caughtUp() }
        // That was the audio from before a pause. Its last words can come some ms after this finalise returned, and one that
        // never returns must not keep Robin deaf.
        if goingOn { return }
        goingOn = true
        let n = recogniser, from = heldFrom
        Task { [self] in
            await forceFinal?()
            try? await Task.sleep(for: .milliseconds(50))
            goOn(n, from)
        }
        Task { [self] in
            try? await Task.sleep(for: .seconds(1))
            goOn(n, from)
        }
    }

    /// Recogniser `n` gets the audio from after the pause.
    private func goOn(_ n: Int, _ from: Double) {
        lock.lock(); defer { lock.unlock() }
        guard goingOn, n == recogniser, from == heldFrom, held != nil, let c = inputCont else { return }
        goingOn = false
        release(to: c)
    }

    /// Under the lock.
    private func caughtUp() {
        behind = false
        log("kept audio worked through")
        sendEnded(open: Ears.join(committed, volatileText))
        sendPartial(Ears.join(committed, volatileText), end: nil, heard: nowMs())
        if dropUntil == .infinity {
            keptUtterance = 0
            finaliseDropped()
        } else if lastText.isEmpty && !tracker.loud(since: keptSince) {
            keptUtterance = 0       // silence so far
        } else if !committed.isEmpty && volatileText.isEmpty {
            // The recogniser's own final came while behind, when nothing may close.
            closeIfNothingNew(utterance, results, after: max(1500, finalizeMs(committed)))
        }
        Task { [self] in listening() }
    }

    /// Restart after 1 s, but never more than once per 10 s.
    /// `urgent`: a change of language, which does not wait for the pause that keeps a failing recogniser from restarting in a loop.
    @available(macOS 26, *)
    private func scheduleAnalyzerRestart(urgent: Bool = false, retryAfterMicRebuild: Bool = false) {
        let sinceLast: Double? = lock.withLock {
            if restartScheduled { return nil }
            if !retryAfterMicRebuild { restartScheduled = true }
            return Date().timeIntervalSince(lastRestart)
        }
        guard let sinceLast else { return }
        let delay = urgent ? 0.05 : max(1.0, 10.0 - sinceLast)
        Task { [self] in
            try? await Task.sleep(nanoseconds: UInt64(delay * 1e9))
            if retryAfterMicRebuild && AVCaptureDevice.authorizationStatus(for: .audio) != .authorized { return }
            let old = lock.withLock { () -> (AudioSink?, Task<Void, Never>?, (@Sendable () async -> Void)?)? in
                if retryAfterMicRebuild {
                    guard !restartScheduled, !paused, reviewPause == nil,
                          stopAnalyzer != nil, needsEnglishRetry() else { return nil }
                    restartScheduled = true
                }
                let old = (inputCont, reader, stopAnalyzer)
                invalidateHeldSpeech()
                finalizeHeldAnalyzer = nil
                lastRestart = Date(); flowing = false
                inputCont = nil; reader = nil; stopAnalyzer = nil; finishAnalyzer = nil; forceFinal = nil
                runningLocale = ""
                checkRefinement()
                recogniser += 1
                return old
            }
            guard let (sink, task, stop) = old else { return }
            // robind learns that nothing listens, so a card that came up before does not take a yes of the next recogniser.
            DispatchQueue.main.async { self.onLanguage?("", nil) }
            sink?.finish(); task?.cancel()
            await stop?()
            log("restarting analyzer")
            if await prepareAnalyzer() {
                lock.withLock { restartScheduled = false }
                waitOver()
                listening()
                followLanguage()
            } else {
                wait(for: "Speech model unavailable, retrying")
                lock.withLock { restartScheduled = false }
                scheduleAnalyzerRestart()
            }
        }
    }

    // MARK: results

    @available(macOS 26, *)
    private static func dictationTranscriber(_ locale: Locale) -> DictationTranscriber {
        var preset = DictationTranscriber.Preset.progressiveShortDictation
        preset.attributeOptions.insert(.audioTimeRange)
        return DictationTranscriber(locale: locale, preset: preset)
    }

    @available(macOS 26, *)
    private static func streamingAnalyzer(_ transcriber: DictationTranscriber) -> SpeechAnalyzer {
        SpeechAnalyzer(modules: [transcriber], options: .init(priority: .high, modelRetention: .processLifetime))
    }

    @available(macOS 26, *)
    private static func readDictation(_ transcriber: DictationTranscriber,
                                      receive: (String, Bool, [Part]) -> Void) async throws {
        for try await result in transcriber.results {
            if Task.isCancelled { return }
            receive(String(result.text.characters), result.isFinal, parts(result))
        }
    }

    private static func join(_ a: String, _ b: String) -> String {
        a.isEmpty ? b : b.isEmpty ? a : hasWords(b) ? a + " " + b : a.hasSuffix(b) ? a : a + b
    }

    /// The recogniser can send the "?" of a question as a result of its own, with a time after the quiet. A piece without
    /// letters or digits belongs to the text before it. A forced finalise can send the same one again.
    private static func hasWords(_ t: String) -> Bool { t.contains { $0.isLetter || $0.isNumber } }

    /// Words after which a sentence is most likely not finished.
    static let needsMore: Set<String> = ["and", "to", "the", "with", "that", "my"]
    /// The longest a sentence waits, whatever the setting and the words.
    static let longestQuietMs = 2000.0
    private static let moreAfterNeedsMoreMs = 600.0

    /// Quiet after speech before the sentence is sent, by what it says so far. `setting`: `speech_pause_ms`, kept
    /// between 400 and 2000 ms, 700 without one. A plain sentence or a task waits that long, an exact "Robin, open X"
    /// 400 ms, a quit or close the larger of 700 ms and the setting, a question the larger of 900 ms and the setting.
    /// After a word that needs more ("and", "to", "the", "with", "that", "my") 600 ms are added, in all at most 2 s.
    /// `plain`, `command` and `quit` replace the defaults (the environment overrides of tests and benches).
    static func quietMs(_ text: String, setting: Double?, plain: Double? = nil, command: Double = 400, quit: Double = 700) -> Double {
        let s = min(longestQuietMs, max(400, setting ?? 700))
        if isWakeOnly(text) { return min(longestQuietMs, max(1000, s)) }
        let base = isQuitShaped(text) ? max(quit, s)
            : isQuestionShaped(text) ? max(900, s)
            : isCommandShaped(text) ? command : (plain ?? s)
        let more = words(text).last.map { needsMore.contains($0) } ?? false
        return min(longestQuietMs, base + (more ? moreAfterNeedsMoreMs : 0))
    }

    /// Quiet after ordinary speech before the utterance is closed, by what it says so far.
    private func finalizeMs(_ text: String) -> Double {
        if daemon == nil { return Ears.quietMs(text, setting: nil) }
        return Ears.quietMs(text, setting: pauseMs, plain: finalizeEnvMs, command: finalizeCommandMs, quit: finalizeQuitMs)
    }

    @available(macOS 26, *)
    private static func parts(_ r: DictationTranscriber.Result) -> [Part] {
        var at = r.range.start.seconds
        return r.text.runs.map {
            let start = $0.audioTimeRange?.start.seconds ?? at
            at = $0.audioTimeRange?.end.seconds ?? at
            return (String(r.text[$0.range].characters), start, at)
        }
    }

    /// In kept audio nothing is finalised, so two orders with quiet between them would come as one, which robind cannot
    /// run. The audio time of the words shows that quiet: what is before it goes to `ended`. Returns the words of this
    /// result that are not in `ended`, as text and one by one. Inside a result the times of words can be off by a second
    /// ("Robin … open Notes" can put "open" before the quiet), so there only the wake word starts something new. Under the
    /// lock.
    private func endEarlier(_ parts: [Part], final: Bool) -> (String, [Part]) {
        var t = "", rest: [Part] = [], at = committedEnd, first = true
        for p in parts {
            guard Ears.hasWords(p.text) else {
                if !committed.isEmpty || !t.isEmpty { t += p.text; rest.append(p) }     // else its text is in `ended`
                continue
            }
            // A "?" that was the whole result before this one is not reported again.
            let mark = t.isEmpty && !Ears.hasWords(volatileText) ? volatileText : ""
            let before = Ears.join(committed, t.trimmingCharacters(in: .whitespacesAndNewlines) + mark)
            if first || (final && Ears.startsWithWake(p.text)), !before.isEmpty, !Ears.isWakeOnly(before),
               (p.start - at) * 1000 >= finalizeMs(before) {
                ended.append((before, givenAt - (given - at) * 1000, at, orderStart(committedParts + rest)))
                committed = ""; volatileText = ""; t = ""; committedParts = []; rest = []; orderFrom = nil
            }
            first = false
            t += p.text; rest.append(p); at = p.end
        }
        return (t.trimmingCharacters(in: .whitespacesAndNewlines), rest)
    }

    /// `open`: the text after them. Under the lock.
    private func sendEnded(open: String) {
        if ended.isEmpty { return }
        for (i, e) in ended.enumerated() {
            // With an order to Robin after it, this is the talk before that one.
            let talk = Ears.toRobin(open) != nil || ended[(i + 1)...].contains { $0.order != nil }
            sendFinal(wholeOrder(e.text, to: talk ? -.infinity : e.to), end: e.at, heard: nowMs(), to: e.to + 0.2)
        }
        ended = []; finalizing = false
        keptUtterance = utterance
    }

    /// `from`: the locale of the recogniser that made the result. What an older recogniser in another language still says
    /// after a new one has started is dropped: it would be sent under the new language.
    func handle(_ text: String, final: Bool, parts: [Part] = [], from locale: String? = nil, recognizerID: Int? = nil) {
        let heard = nowMs()
        var t = text.trimmingCharacters(in: .whitespacesAndNewlines), words = parts
        let quiet = tracker.speechEndMs
        lock.lock(); defer { lock.unlock() }
        if let recognizerID {
            guard recognizerID == recogniser, languageAtStart == languageRevision,
                  analyzerConnection == daemon?.currentConnection else { return }
        }
        if let locale, staleLanguage(locale) { return }
        if paused || heard < dropUntil { return }
        #if ROBIN_PACKAGED_VOICE_BENCH
        if let capture = replayCapture, final, let end = parts.last(where: { Ears.hasWords($0.text) })?.end,
           end.isFinite, end > 0 {
            // A forced finalization can repeat a result whose audio is already committed.
            guard end > capture.lastResultEnd else { return }
            replayCapture?.lastResultEnd = end
        }
        #endif
        if talkDown || heldSpeech != nil {
            if recognizerID != nil, locale != nil { receiveHeldAnalyzer(t, final: final, parts: parts) }
            return
        }
        if recognizerID != nil, let discardAnalyzerThrough {
            let words = parts.filter { Ears.hasWords($0.text) }
            guard !words.isEmpty, words.allSatisfy({ $0.start >= discardAnalyzerThrough }) else { return }
        }
        let end = utterance == keptUtterance ? nil : quiet
        if !t.isEmpty { results += 1 }
        if utterance == keptUtterance && !t.isEmpty && !parts.isEmpty {
            (t, words) = endEarlier(parts, final: final)
            if !behind { sendEnded(open: Ears.join(committed, t)) }
        }
        // Its text was sent: alone it is no utterance.
        if committed.isEmpty && !Ears.hasWords(t) { t = "" }
        orderFrom = orderStart(committedParts + words)
        openEnd = words.last { Ears.hasWords($0.text) }?.end ?? openEnd
        if daemon != nil && traceTiming {
            log("trace result u=\(utterance) final=\(final) end=\(end.map { String(Int($0)) } ?? "-") heard=\(Int(heard)) words=\(wordCount(t))")
        }
        if voiceAccuracy == .best, recognizerID != nil, locale != nil {
            let timed = words.filter { Ears.hasWords($0.text) }
            refinementFirstWord = (committedParts.first { Ears.hasWords($0.text) } ?? timed.first)?.start
            refinementLastWord = (timed.last ?? committedParts.last { Ears.hasWords($0.text) })?.end
            if let end {
                beginRefinement(text: Ears.join(committed, t), end: end)
            }
        }
        if final {
            committed = Ears.join(committed, t)
            committedEnd = parts.last { Ears.hasWords($0.text) }?.end ?? committedEnd
            committedParts += words
            volatileText = ""
            // A forced finalise closes the utterance when it returns (right after its results). A final the
            // recogniser made on its own closes it only if the speaker has been quiet long enough already.
            if !finalizing, let e = end, heard - e >= finalizeMs(committed) {
                close(end: end, heard: heard)
            } else {
                sendPartial(committed, end: end, heard: heard)
                // Music or a fan can hide the quiet after speech, or give only short bits of it: then the recogniser's
                // own final, with nothing new after it, is the end.
                if !finalizing { closeIfNothingNew(utterance, results, after: max(1500, finalizeMs(committed))) }
            }
        } else {
            volatileText = t
            volatileStart = parts.first { Ears.hasWords($0.text) }?.start ?? 0
            sendPartial(Ears.join(committed, t), end: end, heard: heard)
        }
    }

    private func receiveHeldAnalyzer(_ text: String, final: Bool, parts: [Part]) {
        guard let turn = heldSpeech, turn.context == daemon?.heldSpeechContext else { clearHeldSpeech(); return }
        let words = parts.filter { Self.hasWords($0.text) }
        guard let end = words.last?.end, end > (turn.finalEnd ?? turn.analyzerStart) else { return }
        guard words.allSatisfy({
            $0.start.isFinite && $0.end.isFinite && $0.start >= turn.analyzerStart && $0.start < $0.end && $0.end <= given
        }) else {
            // There is no reliable way to extract only held speech from this result.
            clearHeldSpeech()
            return
        }
        // An overlapping final cannot safely be joined to already committed text.
        if let committedEnd = turn.finalEnd, words.contains(where: { $0.start < committedEnd }) {
            clearHeldSpeech()
        } else if final {
            heldSpeech?.text = Self.join(turn.text, text)
            heldSpeech?.finalEnd = end
            if let pending = turn.volatileEnd, end >= pending { heldSpeech?.volatileEnd = nil }
        } else {
            heldSpeech?.volatileEnd = end
        }
    }

    #if ROBIN_COMPATIBILITY_TESTS
    private var heldAnalyzerFixture = false

    /// Model-free input and results use the same capture gate and callbacks as the analyzer.
    func installHeldAnalyzerFixture(locale: String, finalize: @escaping @Sendable (Double) async -> Bool) -> Int {
        lock.withLock {
            heldAnalyzerFixture = true
            analyzerConnection = daemon?.currentConnection
            languageAtStart = languageRevision
            runningLocale = locale
            finalizeHeldAnalyzer = finalize
            release(to: AudioSink(feed: { _ in }, finish: {}))
            checkRefinement()
            return recogniser
        }
    }
    #endif

    /// The result must come from the exact locale that is running. Under the lock.
    private func staleLanguage(_ locale: String) -> Bool {
        runningLocale.isEmpty || Tongues.canonical(locale) != Tongues.canonical(runningLocale)
    }

    /// The language the recogniser runs in, in every transcript that is not English (`lang`, docs/PROTOCOL.md). English
    /// carries none: the messages stay as they were. Under the lock.
    private func tagged(_ m: [String: Any]) -> [String: Any] {
        guard !runningLocale.isEmpty, !Tongues.isEnglish(runningLocale) else { return m }
        var out = m
        out["lang"] = runningLocale
        return out
    }

    /// What listens now, for tests: the locale the transcripts say.
    func running(_ locale: String) { lock.withLock { runningLocale = locale; up = true } }

    private func closeIfNothingNew(_ u: Int, _ seen: Int, after ms: Double) {
        let task = Task { [self] in
            try? await Task.sleep(for: .milliseconds(ms))
            if Task.isCancelled { return }
            lock.withLock {
                if daemon == nil && paused { return }
                if utterance == u && results == seen && !finalizing && !behind { close(end: tracker.speechEndMs, heard: nowMs()) }
            }
        }
        #if ROBIN_PACKAGED_VOICE_BENCH
        replayCapture?.idleClose?.cancel()
        replayCapture?.idleClose = task
        #endif
    }

    /// Under the lock.
    private func sendPartial(_ full: String, end: Double?, heard: Double) {
        // The number of this utterance is known only when those before it are sent.
        if full.isEmpty || full == lastText || !ended.isEmpty { return }
        lastText = full
        sentEnd = end
        #if ROBIN_PACKAGED_VOICE_BENCH
        if replayCapture != nil {
            replayCapture?.result.partials += 1
            return
        }
        #endif
        traceTranscript(full, u: utterance, final: false, end: end, heard: heard)
        log("transcript u=\(utterance) words=\(wordCount(full)) final=false")
        daemon?.send(tagged(["type": "transcript", "utterance": utterance, "text": full, "final": false,
                            "t_speech_end": end as Any? ?? NSNull(), "t_heard": heard]), connection: analyzerConnection)
    }

    /// Ends the current utterance with everything heard in it. Under the lock. Sent under the lock (send never
    /// blocks) so a late speechEndChanged cannot overtake the final.
    /// `finalized`: the audio time that a finalise covered. A not-final result that came after the finalise's own results
    /// is new speech, and the recogniser reports it again in the next utterance, so it is left out.
    private func close(end: Double?, heard: Double, finalized: Double? = nil) {
        if daemon == nil && committed.isEmpty {
            finalizing = false
            return
        }
        let alone = daemon == nil || (finalized != nil && !committed.isEmpty)
        let full = alone ? committed : Ears.join(committed, volatileText)
        let last = alone ? committedEnd : openEnd
        #if ROBIN_PACKAGED_VOICE_BENCH
        var detectedEnd = end
        if let capture = replayCapture, let end {
            // Match an energy-detected end to this utterance, and consume it at most once.
            let last = committedParts.last(where: { Ears.hasWords($0.text) })
            if let last, let index = capture.detectedEnds.firstIndex(of: end),
               end >= capture.startedAt + last.start * 1000 - 20,
               index == 0 || capture.startedAt + last.end * 1000 > capture.detectedEnds[index - 1],
               end > capture.lastTimedEnd, end <= heard {
                replayCapture?.lastTimedEnd = end
            } else {
                detectedEnd = nil
            }
        }
        #else
        let detectedEnd = end
        #endif
        committed = ""; volatileText = ""; committedParts = []; openEnd = nil; orderFrom = nil; finalizing = false
        if full.isEmpty && lastText.isEmpty { return }
        sendFinal(wholeOrder(full, to: last), end: detectedEnd, heard: heard, to: finalized ?? given - 0.2,
                  ordinaryClose: true)
    }

    /// `to`: the audio time up to which everything is sent. Under the lock.
    private func sendFinal(_ full: String, end: Double?, heard: Double, to: Double, speech: Daemon.SpeechContext? = nil,
                           ordinaryClose: Bool = false) {
        let u = utterance
        // With an order still to come, the quiet has to end the next one too, or nobody hears that it was lost.
        utterance += 1; lastText = orderAt == nil ? "" : lastText; sentEnd = end
        openFrom = max(openFrom, to)
        #if ROBIN_PACKAGED_VOICE_BENCH
        if replayCapture != nil {
            if Ears.hasWords(full) {
                replayCapture?.result.finals.append(.init(text: full, latencyMs: end.map { Int((heard - $0).rounded()) }))
            }
            return
        }
        #endif
        if let s = Ears.toRobin(full) { DispatchQueue.main.async { self.onHeard?(s) } }
        if speech == nil { traceTranscript(full, u: u, final: true, end: end, heard: heard) }
        log("transcript u=\(u) words=\(wordCount(full)) final=true")
        var message = tagged(["type": "transcript", "utterance": u, "text": full, "final": true,
                              "t_speech_end": end as Any? ?? NSNull(), "t_heard": heard])
        if voiceAccuracy == .best {
            if ordinaryClose, let turn = refinement, turn.utterance == u, turn.end == end,
               let first = refinementFirstWord, first >= turn.audio.lowerBound - 0.02,
               let last = refinementLastWord, last <= turn.audio.upperBound, nowMs() < turn.end + Self.refinementWindowMs,
               !tracker.loud(since: turn.end), refinementContext(for: full) == turn.context {
                message["refining"] = turn.locale
            } else {
                cancelRefinement()
            }
            refinementAudioFrom = max(refinementAudioFrom, refinementLastWord ?? given)
            refinementFirstWord = nil
            refinementLastWord = nil
            refinementNeedsWordAfter = nil
        }
        let sent = daemon?.send(message, connection: analyzerConnection, speech: speech)
        if message["refining"] != nil {
            if sent == .refining {
                refinement?.final = (full, heard)
                if refinement?.candidate != nil { completeRefinement() }
            } else {
                cancelRefinement()
            }
        }
    }

    private func traceTranscript(_ text: String, u: Int, final: Bool, end: Double?, heard: Double) {
        guard traceTiming else { return }
        log("trace u=\(u) final=\(final) end=\(end.map { String(Int($0)) } ?? "-") heard=\(Int(heard)) words=\(wordCount(text))")
    }

    /// The text from the first sentence that begins with the wake word: "Okay. Robin, quit Mail." gives "Robin, quit Mail."
    static func toRobin(_ text: String) -> String? {
        text.range(of: #"(?is)(?:^|(?<=[.?!]\s))(?:(?:hey|ok|okay),?\s+)?rob[iy]n\b.*"#, options: .regularExpression).map { String(text[$0]) }
    }

    /// When the order that `toRobin` finds in these words of the open utterance starts. nil: none. Under the lock.
    private func orderStart(_ parts: [Part]) -> Double? {
        func order(from i: Int) -> String? {
            Ears.toRobin(parts[i...].map { $0.text.trimmingCharacters(in: .whitespacesAndNewlines) }.joined(separator: " "))
        }
        guard let whole = order(from: 0) else { return nil }
        return parts.indices.last { order(from: $0) == whole }.map { max(parts[$0].start, orderFrom ?? parts[$0].end - Ears.nameLagS) }
    }

    /// The sound level of the audio that goes to the recogniser.
    func hear(_ p: UnsafePointer<Float>, count: Int, rate: Double, arrivalMs: Double) {
        if !usesLegacy {
            tracker.feed(p, count: count, rate: rate, arrivalMs: arrivalMs)
            speechEndChanged()
        }
        let due = lock.withLock { () -> Bool in
            if usesLegacy {
                guard !paused, !legacyMicChanging else { return false }
                // Retire a superseded result before its callback can acquire the same lock.
                tracker.feed(p, count: count, rate: rate, arrivalMs: arrivalMs)
                if !talkDown, heldSpeech == nil { endLegacyTurnIfNeeded(tracker.speechEndMs) }
            }
            guard levelTo != nil, count > 0, arrivalMs - levelAt >= 66 else { return false }
            levelAt = arrivalMs
            return true
        }
        guard due else { return }
        var sum: Float = 0
        for i in 0..<count { sum += p[i] * p[i] }
        // -50 dB is a quiet room, -10 dB a loud voice close by.
        let db = 10 * log10(max(sum / Float(count), 1e-9))
        sendLevel(min(1, max(0, (db + 50) / 40)))
    }

    /// Read again on the main queue: a level that arrives after the window closed goes nowhere.
    private func sendLevel(_ v: Float) { DispatchQueue.main.async { self.onLevel?(v) } }

    // MARK: on-device refinement

    func configureRefinement(_ choice: VoiceAccuracy?, checkAvailability: Bool) {
        lock.withLock {
            if voiceAccuracy != choice {
                resetRefinement()
                stopPreparingRefinement()
                voiceAccuracy = choice
            }
            if checkAvailability && !inspectRefinement {
                switch refinementState {
                case .failed, .missing: checkedRefinementLocale = nil
                default: break
                }
            }
            inspectRefinement = checkAvailability
            checkRefinement()
            prepareRefinementIfNeeded()
        }
    }

    private func setRefinementStatus(_ status: SpeechRefinementStatus) {
        guard refinementState != status else { return }
        refinementState = status
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            onRefinementStatus?(refinementStatus)
        }
    }

    // An availability probe runs only while Settings is open or the saved choice is Best.
    private func checkRefinement() {
        let status: SpeechRefinementStatus
        let locale = runningLocale
        if usesLegacy || audioFile != nil || refinementBackend == nil {
            status = .unsupported
        } else if voiceAccuracy == nil || (!inspectRefinement && voiceAccuracy != .best) {
            status = .waiting
        } else if locale.isEmpty || languageAtStart != languageRevision {
            status = .waiting
        } else if !Tongues.isEnglish(locale) || Locale(identifier: locale).region == nil ||
                    wantedLocale.map({ !Tongues.isEnglish($0) }) == true {
            status = .nonEnglish
        } else if let wantedLocale, Locale(identifier: wantedLocale).identifier(.bcp47) != locale {
            status = .waiting
        } else {
            guard checkedRefinementLocale != locale, let refinementBackend else { return }
            refinementCheck?.cancel()
            checkedRefinementLocale = locale
            setRefinementStatus(.checking)
            refinementCheck = Task { [weak self] in
                let installed = await refinementBackend.available(locale)
                guard let self, !Task.isCancelled else { return }
                lock.withLock {
                    guard !Task.isCancelled, checkedRefinementLocale == locale else { return }
                    refinementCheck = nil
                    setRefinementStatus(installed ? .ready(locale) : .missing(locale))
                    prepareRefinementIfNeeded()
                }
            }
            return
        }
        refinementCheck?.cancel()
        refinementCheck = nil
        checkedRefinementLocale = nil
        stopPreparingRefinement()
        setRefinementStatus(status)
    }

    // Prepare the exact installed model as soon as it is enabled. The analyzer
    // stays idle until we have an eligible pause, then belongs to that attempt.
    private func prepareRefinementIfNeeded() {
        guard voiceAccuracy == .best, preparedRefinement == nil, refinementWork == nil,
              refinementState == .ready(runningLocale), let refinementBackend else { return }
        let locale = runningLocale
        preparedRefinement = Task { try await refinementBackend.prepare(locale) }
    }

    private func stopPreparingRefinement() {
        preparedRefinement?.cancel()
        preparedRefinement = nil
    }

    private func refinementContext(for text: String) -> Daemon.SpeechContext? {
        guard voiceAccuracy == .best, !paused, !usesLegacy, !behind, !restartScheduled, held == nil,
              reviewPause == nil, !talkDown, heldSpeech == nil, utterance != keptUtterance, orderAt == nil,
              languageAtStart == languageRevision, audioFile == nil,
              refinementState == .ready(runningLocale),
              let context = daemon?.refinementContext, context.context.connection == analyzerConnection,
              text.split(whereSeparator: \.isWhitespace).filter({ $0.contains { $0.isLetter || $0.isNumber } }).count >= 4,
              Ears.toRobin(text) != nil || context.activeTask else { return nil }
        return context.context
    }

    private func beginRefinement(text: String, end: Double) {
        guard refinement == nil, refinementWork == nil, attemptedRefinementEnd != end,
              let prepared = preparedRefinement, let context = refinementContext(for: text),
              let first = refinementFirstWord, let last = refinementLastWord,
              first.isFinite, last.isFinite, last > first,
              first >= refinementAudioFrom, first >= recentFrom, first >= openFrom,
              refinementNeedsWordAfter.map({ last > $0 }) != false,
              end <= nowMs(), !tracker.loud(since: end) else { return }
        let remaining = end + Self.refinementWindowMs - nowMs()
        // Check that the recognizer has got as far as the quiet pause. This also
        // prevents a stalled recognizer from attaching audio of newer words.
        let speechEndInAudio = given - (refinementGivenAt - end) / 1000
        let upper = min(given, speechEndInAudio + 0.08)
        guard remaining > 0, speechEndInAudio - last <= 0.35, last <= upper,
              upper - first <= Self.heldMaxS, !recent.isEmpty else { return }

        let turn = Refinement(utterance: utterance, locale: runningLocale, context: context, end: end, audio: first..<upper)
        let audio = RefinementAudio(buffers: recent, bufferStart: recentFrom, range: turn.audio)
        refinement = turn
        preparedRefinement = nil
        attemptedRefinementEnd = end
        let id = turn.id, locale = turn.locale
        refinementWork = Task { [weak self] in
            var text: String?
            var failure: SpeechRefinementStatus?
            do {
                text = try await withTaskCancellationHandler {
                    let analyzer = try await prepared.value
                    try Task.checkCancellation()
                    return try await analyzer.recognize(audio)
                } onCancel: {
                    prepared.cancel()
                }
            }
            catch SpeechRefinementBackend.Failure.assets { failure = .missing(locale) }
            catch { failure = .failed(locale) }
            guard let self else { return }
            lock.withLock {
                refinementWork = nil
                defer { prepareRefinementIfNeeded() }
                guard !Task.isCancelled, refinement?.id == id else { return }
                refinement?.candidate = text ?? ""
                if refinement?.final != nil { completeRefinement() }
                if let failure { setRefinementStatus(failure) }
            }
        }
        refinementTimer = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(remaining)) }
            catch { return }
            guard let self else { return }
            lock.withLock { if refinement?.id == id { cancelRefinement() } }
        }
    }

    private func completeRefinement() {
        guard refinementDelivery == nil, let turn = refinement,
              let final = turn.final, let candidate = turn.candidate else { return }
        let names = refinementNames
        // The primary final has already been enqueued. Text comparison and
        // vocabulary scanning stay off both the audio thread and the final path.
        refinementDelivery = Task { [weak self] in
            let text = SpeechRefinementText.accept(candidate, original: final.text, names: names) ?? ""
            guard let self else { return }
            lock.withLock {
                guard !Task.isCancelled, refinement?.id == turn.id else { return }
                cancelRefinement(release: false)
                sendRefinement(turn, text: tracker.loud(since: turn.end) ? "" : text)
            }
        }
    }

    private func sendRefinement(_ turn: Refinement, text: String) {
        guard let final = turn.final, nowMs() < turn.end + Self.refinementWindowMs else { return }
        daemon?.send(["type": "transcript_better", "utterance": turn.utterance, "text": text,
                      "lang": turn.locale, "t_heard": final.heard], connection: turn.context.connection,
                     speech: text.isEmpty ? nil : turn.context, correctionDeadline: turn.end + Self.refinementWindowMs)
    }

    private func cancelRefinement(release: Bool = true) {
        guard let turn = refinement else { return }
        refinement = nil
        refinementTimer?.cancel()
        refinementTimer = nil
        refinementWork?.cancel()
        refinementDelivery?.cancel()
        refinementDelivery = nil
        if release { sendRefinement(turn, text: "") }
    }

    private func resetRefinement() {
        if voiceAccuracy == .best { daemon?.cancelRefinement() }
        cancelRefinement()
        refinementAudioFrom = given
        attemptedRefinementEnd = nil
        refinementFirstWord = nil
        refinementLastWord = nil
        refinementNeedsWordAfter = nil
    }

    /// The recogniser often has the whole command before 100 ms of quiet has passed, so the text it sent carried no
    /// speech-end time. When that time becomes known, the same text goes again with it.
    private func speechEndChanged() {
        let end = tracker.speechEndMs
        lock.lock(); defer { lock.unlock() }
        guard !paused, !talkDown, heldSpeech == nil else { return }
        if behind && inputCont != nil && nowMs() > behindUntil { workedThrough() }
        if end == nil {
            if let turn = refinement, tracker.loud(since: turn.end) {
                refinementNeedsWordAfter = given
                cancelRefinement()
            }
            // Speech started again after a pause: tell the daemon now, before any words are recognised.
            if lastEndSeen != nil {
                lastEndSeen = nil
                daemon?.send(["type": "voice", "t": nowMs()])
            }
            return
        }
        let newPause = end != lastEndSeen
        lastEndSeen = end
        guard let end, !behind else { return }
        if voiceAccuracy == .best, newPause { beginRefinement(text: lastText, end: end) }
        #if ROBIN_PACKAGED_VOICE_BENCH
        if let capture = replayCapture, end > (capture.detectedEnds.last ?? -.infinity) {
            replayCapture?.detectedEnds.append(end)
        }
        #endif
        if (daemon == nil || finalizeAfterMs > 0), !lastText.isEmpty, finalizedUtterance != utterance, let forceFinal,
           nowMs() - end >= finalizeMs(lastText) {
            finalizedUtterance = utterance
            finalizing = true
            // Quiet for 400 ms or more by now, and the time given for a new word can be 0.1 s early.
            let u = utterance, new = given - 0.2
            let task = Task { [self] in
                await forceFinal()
                // Its final result has been handled by now, or is late (some ms, once 0.5 s on a busy Mac): closed without
                // it, the utterance would come once more, and the order would run twice. Then close it with all of it.
                // A new word: the speaker goes on, and all results of the finalise are here.
                for _ in 0..<100 where lock.withLock({ utterance == u && !volatileText.isEmpty && (committed.isEmpty || volatileStart < new) }) {
                    do { try await Task.sleep(for: .milliseconds(10)) }
                    catch { return }
                }
                if Task.isCancelled { return }
                lock.withLock {
                    if daemon == nil && paused { return }
                    if utterance == u && finalizing { close(end: end, heard: nowMs(), finalized: new) }
                }
            }
            #if ROBIN_PACKAGED_VOICE_BENCH
            replayCapture?.finalization = task
            #endif
        }
        // Read and recheck under one lock: an utterance that was closed already has lastText == "".
        guard end != sentEnd, !lastText.isEmpty, utterance != keptUtterance else { return }
        sentEnd = end
        #if ROBIN_PACKAGED_VOICE_BENCH
        if replayCapture != nil {
            replayCapture?.result.partials += 1
            return
        }
        #endif
        daemon?.send(tagged(["type": "transcript", "utterance": utterance, "text": lastText, "final": false,
                            "t_speech_end": end, "t_heard": nowMs()]), connection: analyzerConnection)
    }

    private func seconds(_ b: AVAudioPCMBuffer) -> Double { Double(b.frameLength) / b.format.sampleRate }

    /// Under the lock.
    private func trimRecent() {
        while let old = recent.first, recentFrom + seconds(old) <= openFrom || given - recentFrom > Ears.heldMaxS {
            recentFrom += seconds(old); recent.removeFirst()
        }
    }

    func yield(_ buf: AVAudioPCMBuffer, captured: ClosedRange<Double>? = nil,
               tapTime: AVAudioTime? = nil, tapBuffer: AVAudioPCMBuffer? = nil, arrivalMs: Double? = nil) {
        lock.lock(); defer { lock.unlock() }
        guard !paused else { return }
        if talkDown {
            let meter = tapBuffer ?? buf
            feedHeldSpeech(buf, meter: meter, captured: captured ?? captureRange(tapTime, in: meter))
            return
        }
        if heldSpeech != nil { return }
        if let after = audioAfterHold {
            guard let captured = captured ?? captureRange(tapTime, in: tapBuffer ?? buf),
                  captured.lowerBound >= after else { return }
            audioAfterHold = nil
        }
        if usesLegacy { feedLegacy(buf); return }
        given += seconds(buf); givenAt = nowMs()
        if voiceAccuracy == .best {
            refinementGivenAt = arrivalMs ?? givenAt
            if daemon?.refinementContext == nil {
                cancelRefinement()
                refinementAudioFrom = given
            }
        }
        // The text of kept audio is sent seconds later, when robind cannot tell any more that it was Robin's own voice.
        var keep = buf
        if daemon?.voiceInRoom == true, let quiet = AVAudioPCMBuffer(pcmFormat: buf.format, frameCapacity: buf.frameLength) {
            quiet.frameLength = buf.frameLength
            for b in UnsafeMutableAudioBufferListPointer(quiet.mutableAudioBufferList) { if let d = b.mData { memset(d, 0, Int(b.mDataByteSize)) } }
            keep = quiet
        }
        if held == nil {
            inputCont?.feed(buf)
            recent.append(keep)
            trimRecent()
            return
        }
        held?.append(keep)
        while given - heldFrom > Ears.heldMaxS, let old = held?.first {
            given -= seconds(old); held?.removeFirst(); heldDropped += 1
            if let at = orderAt {
                orderAt = at - seconds(old)
                if at - seconds(old) < -Ears.wordSlackS { loseOrder() }
            }
        }
    }

    // The tap can deliver a buffer after a key edge. The audio host time marks its first sample.
    private func captureRange(_ time: AVAudioTime?, in buffer: AVAudioPCMBuffer) -> ClosedRange<Double>? {
        guard let time, time.isHostTimeValid else { return nil }
        let age = AVAudioTime.seconds(forHostTime: mach_absolute_time()) - AVAudioTime.seconds(forHostTime: time.hostTime)
        let start = nowMs() - age * 1000
        return start...(start + seconds(buffer) * 1000)
    }

    private func feedHeldSpeech(_ buffer: AVAudioPCMBuffer, meter: AVAudioPCMBuffer, captured: ClosedRange<Double>?) {
        guard let turn = heldSpeech else { return }
        guard turn.context == daemon?.heldSpeechContext else { clearHeldSpeech(); return }
        guard let captured, captured.lowerBound >= turn.pressed, captured.upperBound <= nowMs(),
              let samples = meter.floatChannelData?[0], meter.frameLength > 0 else { return }
        let wasQuiet = heldTracker.speechEndMs != nil
        heldSpeech?.audioEnd = max(turn.audioEnd ?? turn.pressed, captured.upperBound)
        heldTracker.feed(samples, count: Int(meter.frameLength), rate: meter.format.sampleRate, arrivalMs: captured.upperBound)
        let loud = heldTracker.loud(since: captured.lowerBound)
        if usesLegacy {
            feedHeldLegacy(buffer, end: captured.upperBound, loud: loud)
        } else {
            if loud && (wasQuiet || turn.latestVoiceStart == nil) { heldSpeech?.latestVoiceStart = given }
            given += seconds(buffer)
            inputCont?.feed(buffer)
        }
    }

    // MARK: file

    #if ROBIN_PACKAGED_VOICE_BENCH
    struct ReplayRecognition: Sendable {
        let text: String
        let final: Bool
        let parts: [Part]
    }

    // The benchmark supplies a fresh stream per file. Tests replace only the recognition stream.
    struct ReplayAnalyzer: @unchecked Sendable {
        let format: AVAudioFormat
        let start: @Sendable (AVAudioFormat) async throws -> Void
        let feed: @Sendable (AVAudioPCMBuffer) -> Void
        let endInput: @Sendable () -> Void
        let read: @Sendable (@Sendable (ReplayRecognition) -> Void) async throws -> Void
        let forceFinal: @Sendable () async throws -> Void
        let finish: @Sendable () async throws -> Void
        let cancel: @Sendable () async -> Void
    }

    private struct ReplayCapture {
        var result = Bench.ReplayResult()
        var startedAt = Double.infinity
        var detectedEnds: [Double] = []
        var lastTimedEnd = -Double.infinity
        var lastResultEnd = -Double.infinity
        var finalization: Task<Void, Never>?
        var idleClose: Task<Void, Never>?
        var inputEnded = false
        var forceFailed = false
    }

    private var replayCapture: ReplayCapture?

    private init(recordedReplay: ReplayCapture) {
        refinementBackend = nil
        refinementNames = []
        daemon = nil
        audioFile = nil
        usesLegacy = false
        legacyRecognizerFor = { _ in nil }
        injectedLegacyInput = nil
        voiceSettings = nil
        replayCapture = recordedReplay
    }

    @available(macOS 26, *)
    static func replay(_ audio: Bench.ReplayAudio, locale: Locale) async throws -> Bench.ReplayResult {
        try Task.checkCancellation()
        // Recheck after the offline pass. The installed model catalog can change while it runs.
        let installed = await DictationTranscriber.installedLocales
        guard installed.contains(where: { $0.identifier(.bcp47) == locale.identifier(.bcp47) }) else {
            throw Bench.ReplayError.model
        }
        let transcriber = dictationTranscriber(locale)
        let analyzer = streamingAnalyzer(transcriber)
        guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else {
            throw Bench.ReplayError.model
        }
        let (input, continuation) = AsyncStream<AnalyzerInput>.makeStream()
        let stream = ReplayAnalyzer(
            format: format,
            start: { format in
                try Task.checkCancellation()
                try await analyzer.prepareToAnalyze(in: format)
                try Task.checkCancellation()
                try await analyzer.start(inputSequence: input)
            },
            feed: { continuation.yield(AnalyzerInput(buffer: $0)) },
            endInput: { continuation.finish() },
            read: { receive in
                try await readDictation(transcriber) { text, final, parts in
                    receive(.init(text: text, final: final, parts: parts))
                }
            },
            forceFinal: { try await analyzer.finalize(through: nil) },
            finish: { try await analyzer.finalizeAndFinishThroughEndOfInput() },
            cancel: { await analyzer.cancelAndFinishNow() })
        return try await replay(audio, analyzer: stream)
    }

    private enum ReplayStep: Sendable { case started, drained, read }

    static func replay(_ audio: Bench.ReplayAudio, analyzer: ReplayAnalyzer,
                       timeout: Duration? = nil) async throws -> Bench.ReplayResult {
        let ears = Ears(recordedReplay: ReplayCapture())
        ears.inputCont = AudioSink(feed: analyzer.feed, finish: analyzer.endInput)
        ears.forceFinal = { [weak ears] in
            do { try await analyzer.forceFinal() }
            catch {
                guard let ears, !Task.isCancelled else { return }
                ears.lock.withLock { ears.replayCapture?.forceFailed = true }
            }
        }
        let duration = Double(audio.samples.frameLength) / audio.samples.format.sampleRate
        let silence = 1.2
        return try await withThrowingTaskGroup(of: ReplayStep.self) { group in
            group.addTask {
                try await Task.sleep(for: timeout ?? .seconds(duration + silence + 15))
                throw Bench.ReplayError.timeout
            }
            group.addTask {
                try await analyzer.start(analyzer.format)
                return .started
            }
            do {
                _ = try await group.next() // Only startup can return before the deadline.
                try Task.checkCancellation()
                group.addTask {
                    try await analyzer.read { result in
                        ears.handle(result.text, final: result.final, parts: result.parts)
                    }
                    guard ears.lock.withLock({ ears.replayCapture?.inputEnded == true }) else {
                        throw FileFeedError.recognition
                    }
                    return .read
                }
                group.addTask {
                    ears.lock.withLock { ears.replayCapture?.startedAt = nowMs() }
                    try await ears.feedFile(audio.samples, fmt: analyzer.format, silence: silence)
                    ears.lock.withLock { ears.replayCapture?.inputEnded = true }
                    analyzer.endInput()
                    let finalization = ears.lock.withLock { ears.replayCapture?.finalization }
                    try await analyzer.finish()
                    await finalization?.value
                    return .drained
                }
                _ = try await group.next()
                _ = try await group.next()
                try Task.checkCancellation()
                let result = try ears.lock.withLock {
                    guard ears.replayCapture?.forceFailed == false else { throw FileFeedError.recognition }
                    ears.close(end: ears.tracker.speechEndMs, heard: nowMs())
                    return ears.replayCapture!.result
                }
                group.cancelAll()
                await ears.stopReplay()
                return result
            } catch {
                group.cancelAll()
                await ears.stopReplay {
                    analyzer.endInput()
                    await analyzer.cancel()
                }
                throw error
            }
        }
    }

    private func stopReplay(cancel: (() async -> Void)? = nil) async {
        let (force, idle) = lock.withLock {
            paused = true
            inputCont = nil
            forceFinal = nil
            return (replayCapture?.finalization, replayCapture?.idleClose)
        }
        force?.cancel()
        idle?.cancel()
        await cancel?()
        await force?.value
        await idle?.value
    }
    #endif

    private func feedFile(_ path: String, fmt: AVAudioFormat) async {
        guard let file = try? AVAudioFile(forReading: URL(fileURLWithPath: path)),
              let all = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)),
              (try? file.read(into: all)) != nil else { log("cannot read audio file"); return }
        do { try await feedFile(all, fmt: fmt) }
        catch { log("cannot feed audio file"); return }
        log("file fed")
    }

    private enum FileFeedError: Error { case format, conversion, recognition }

    private func feedFile(_ all: AVAudioPCMBuffer, fmt: AVAudioFormat, silence: Double = 0) async throws {
        let src = all.format
        guard let conv = AVAudioConverter(from: src, to: fmt),
              let d = all.floatChannelData?[0] else { throw FileFeedError.format }
        let step = AVAudioFrameCount(src.sampleRate * 0.02)
        guard step > 0 else { throw FileFeedError.format }
        let total = all.frameLength + AVAudioFrameCount(src.sampleRate * silence)
        let clock = ContinuousClock()
        let start = clock.now
        var pos: AVAudioFrameCount = 0
        while pos < total {
            let n = min(step, total - pos)
            let deadline = start.advanced(by: .seconds(Double(pos + n) / src.sampleRate))
            if silence > 0 {
                try await clock.sleep(until: deadline, tolerance: .zero)
                #if ROBIN_PACKAGED_VOICE_BENCH
                if lock.withLock({ replayCapture?.forceFailed == true }) { throw FileFeedError.recognition }
                #endif
            }
            if !isPaused, let chunk = AVAudioPCMBuffer(pcmFormat: src, frameCapacity: n) {
                chunk.frameLength = n
                let channel = chunk.floatChannelData![0]
                let frames = pos < all.frameLength ? min(all.frameLength - pos, n) : 0
                if frames > 0 { memcpy(channel, d + Int(pos), Int(frames) * MemoryLayout<Float>.size) }
                if frames < n { memset(channel + Int(frames), 0, Int(n - frames) * MemoryLayout<Float>.size) }
                hear(channel, count: Int(n), rate: src.sampleRate, arrivalMs: nowMs())
                var failed = false
                if let out = convert(chunk, conv, fmt, failure: { failed = true }) { yield(out) }
                if silence > 0 && failed { throw FileFeedError.conversion }
            } else if silence > 0 {
                throw FileFeedError.conversion
            }
            pos += n
            if silence == 0 { try? await clock.sleep(until: deadline, tolerance: .zero) }
        }
    }

    private func convert(_ buf: AVAudioPCMBuffer, _ conv: AVAudioConverter, _ fmt: AVAudioFormat,
                         failure: (() -> Void)? = nil) -> AVAudioPCMBuffer? {
        let cap = AVAudioFrameCount(Double(buf.frameLength) * fmt.sampleRate / buf.format.sampleRate) + 16
        guard let out = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: cap) else { failure?(); return nil }
        var fed = false
        let status = conv.convert(to: out, error: nil) { _, st in
            if fed { st.pointee = .noDataNow; return nil }
            fed = true; st.pointee = .haveData; return buf
        }
        if status == .error { failure?() }
        return out.frameLength > 0 ? out : nil
    }

    // MARK: mic (all on micQueue)

    private func canRunLegacyMic() -> Bool {
        injectedLegacyInput == nil && audioFile == nil && lock.withLock { legacyReady && legacyEnabled } &&
            AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
    }

    // In particular, changing voice processing can reconfigure the device while the review recorder uses it.
    private func canConfigureMic() -> Bool {
        guard lock.withLock({ reviewPause == nil && (!usesLegacy || !paused) }),
              usesLegacy ? canRunLegacyMic() : AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
            micDeferred = true
            return false
        }
        return true
    }

    private func startMic() {
        micDeferred = false
        micGeneration += 1
        let gen = micGeneration
        let e = AVAudioEngine()
        engine = e
        if let o = configObserver { NotificationCenter.default.removeObserver(o) }
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: e, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            // Starting the engine with voice processing posts a change of its own: not a new device. A real change stops
            // the engine, so look again a little later.
            let early = Date().timeIntervalSince(self.lock.withLock { self.micStartedAt }) < MicSwitch.earlyS
            let looks = self.lock.withLock {
                if early && self.voiceAccuracy == .best { self.resetRefinement() }
                return self.micSwitch.changed(early: early)
            }
            if early {
                log("audio configuration changed just after the start")
                for s in looks {
                    self.micQueue.asyncAfter(deadline: .now() + s) { [weak self] in
                        guard let self, gen == self.micGeneration, let e = self.engine, !e.isRunning else { return }
                        // Paused: the resume builds a new engine.
                        if self.isPaused { self.micReady = false } else { self.scheduleMicRebuild() }
                    }
                }
                return
            }
            log("audio configuration changed")
            self.scheduleMicRebuild()
        }
        installTapAndStart()
    }

    private func scheduleMicRebuild() {
        lock.withLock {
            flowing = false
            invalidateHeldSpeech()
            if usesLegacy {
                legacyMicChanging = true
                cancelLegacyTurn()
            }
        }
        micQueue.async { [self] in rebuildMic() }
    }

    private func rebuildMic() {
        guard !isPaused else { micDeferred = true; return }
        guard canConfigureMic() else { return }
        status("Switching microphone")
        // A new device: tear the old engine down and build a fresh one, so the tap is installed with the new
        // device's format. Reusing the engine can report a stale format, and a tap with the wrong format throws
        // an Objective-C exception that ends the app.
        if let old = engine {
            lock.withLock { invalidateHeldSpeech() }
            old.inputNode.removeTap(onBus: 0)
            micReady = false
            old.stop()
        }
        startMic()
        guard engine?.isRunning == true else { return }
        if usesLegacy {
            refreshLegacy(retryAfterMicRebuild: true)
        } else if #available(macOS 26, *), lock.withLock({ !paused && stopAnalyzer != nil && needsEnglishRetry() }) {
            scheduleAnalyzerRestart(urgent: true, retryAfterMicRebuild: true)
        }
    }

    /// Under the lock. A rebuild can retry an explicit region when a different locale is running.
    private func needsEnglishRetry() -> Bool {
        guard let wanted = wantedLocale.flatMap(EnglishVoiceLocale.init(locale:)) else { return false }
        return EnglishVoiceLocale(locale: runningLocale) != wanted
    }

    private func rebuildConverter() {
        guard let e = engine else { return }
        let inFmt = e.inputNode.outputFormat(forBus: 0)
        lock.lock()
        if inFmt.sampleRate > 0, let f = format, let c = AVAudioConverter(from: inFmt, to: f) {
            if inFmt.channelCount > 1 && f.channelCount == 1 { c.channelMap = [0] }
            converter = c
        }
        lock.unlock()
    }

    /// Stop the tap, rebuild the converter for the current input format, reinstall the tap, restart the engine.
    private func installTapAndStart() {
        guard let e = engine else { return }
        let gen = micGeneration
        let input = e.inputNode
        lock.withLock { invalidateHeldSpeech() }
        input.removeTap(onBus: 0)
        micReady = false
        e.stop()
        // Apple's voice processing: echo cancellation and noise suppression, so the recogniser hears the speaker
        // and less of the room and the speakers. Other audio is ducked as little as macOS allows. Opt-in
        // (ROBIN_VOICE_PROCESSING=1), and off for good if the engine will not start with it.
        if voiceProcessing && !input.isVoiceProcessingEnabled {
            do {
                try input.setVoiceProcessingEnabled(true)
                input.voiceProcessingOtherAudioDuckingConfiguration = .init(enableAdvancedDucking: false, duckingLevel: .min)
                log("voice processing on")
            } catch {
                voiceProcessing = false
                log("voice processing unavailable: \(error.localizedDescription)")
            }
        }
        let inFmt = input.outputFormat(forBus: 0)
        // The tap format must match the device. Right after a device change the node can still report the old
        // format, and installTap would throw (uncatchable): wait and try again instead.
        let hw = input.inputFormat(forBus: 0)
        if !MicSwitch.settled(device: (hw.sampleRate, Int(hw.channelCount)), engine: (inFmt.sampleRate, Int(inFmt.channelCount)),
                              anyChannels: input.isVoiceProcessingEnabled) {
            log("mic format not settled (\(Int(hw.sampleRate)) Hz \(hw.channelCount) ch vs \(Int(inFmt.sampleRate)) Hz \(inFmt.channelCount) ch), retrying")
            let wait = lock.withLock { micSwitch.unsettled() }
            status(hw.sampleRate == 0 && wait >= MicSwitch.slowS ? "No microphone" : "Switching microphone")
            retryMic(gen, after: wait, newEngine: wait >= MicSwitch.slowS); return
        }
        lock.lock(); let f = format; lock.unlock()
        guard inFmt.channelCount > 0, let f, let conv = AVAudioConverter(from: inFmt, to: f) else {
            log("no usable input device"); status("No microphone")
            retryMic(gen, newEngine: true); return
        }
        // Voice processing can give several channels with the processed voice on the first: take that one.
        if inFmt.channelCount > 1 && f.channelCount == 1 { conv.channelMap = [0] }
        lock.withLock { converter = conv; flowing = false; legacyMicChanging = false }
        input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { [self] buf, time in
            if isPaused { return }
            let arrival = nowMs()
            if let ch = buf.floatChannelData?[0] {
                hear(ch, count: Int(buf.frameLength), rate: buf.format.sampleRate, arrivalMs: arrival)
            }
            lock.lock()
            guard !legacyMicChanging else { lock.unlock(); return }
            let c = converter, fm = format
            let first = !flowing; flowing = true
            lock.unlock()
            if first { listening(); log("mic audio flowing") }
            if let c, let fm, let out = convert(buf, c, fm) { yield(out, tapTime: time, tapBuffer: buf, arrivalMs: arrival) }
        }
        micReady = true
        // Paused: the microphone stays off. The resume starts this engine.
        if isPaused || !canConfigureMic() { return }
        e.prepare()
        lock.withLock { micStartedAt = Date() }
        do { try e.start(); lock.withLock { micStartedAt = Date(); micSwitch.started() }; log("mic started (\(Int(inFmt.sampleRate)) Hz, \(inFmt.channelCount) ch)") }
        catch where voiceProcessing {
            log("engine start failed with voice processing, retrying without: \(error.localizedDescription)")
            voiceProcessing = false
            input.removeTap(onBus: 0)
            micReady = false
            try? input.setVoiceProcessingEnabled(false)
            installTapAndStart()
            return
        }
        catch {
            log("engine start failed: \(error.localizedDescription)")
            status("Microphone unavailable")
            input.removeTap(onBus: 0)
            micReady = false
            retryMic(gen)
        }
    }

    private func retryMic(_ gen: Int, after s: Double = MicSwitch.slowS, newEngine: Bool = false) {
        micQueue.asyncAfter(deadline: .now() + s) { [self] in
            guard gen == micGeneration, !isPaused, !micReady, canConfigureMic() else { return }
            if newEngine { startMic() } else { installTapAndStart() }
        }
    }
}

extension Ears: LanguageListener {
    @MainActor func listen(in locale: String?) { listenIn(locale) }
}
