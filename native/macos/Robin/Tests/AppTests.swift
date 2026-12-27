import AVFoundation
import Foundation
import Speech

/// Checks of the app's logic without its windows, microphone or daemon. Run: scripts/test-app.sh
@main
struct AppTests {
    nonisolated(unsafe) static var failed = 0

    static func check(_ ok: Bool, _ what: String) {
        print(ok ? "ok    \(what)" : "FAIL  \(what)")
        if !ok { failed += 1 }
    }

    @MainActor static func main() async {
        #if ROBIN_COMPATIBILITY_TESTS
        if CommandLine.arguments.contains("--speech-refinement") {
            if #available(macOS 26, *) { await speechRefinement() }
            else { check(false, "speech refinement fixture requires macOS 26") }
            exit(failed == 0 ? 0 : 1)
        }
        if CommandLine.arguments.contains("--held-only") {
            await heldKeyTests()
            exit(failed == 0 ? 0 : 1)
        }
        await whatAnOlderRecogniserSaysIsNotSentUnderTheNewLanguage()
        await compatibilityTests()
        exit(failed == 0 ? 0 : 1)
        #else
        steadySoundDoesNotHideTheEndOfSpeech()
        gapsInSpeechStaySpeech()
        await finalWithoutQuietClosesTheUtterance()
        await beatDoesNotKeepTheUtteranceOpen()
        pausedWordsAreNotJoinedToLaterOnes()
        await nothingEndsWhileKeptAudioIsQueued()
        await keptOrderOverMusicStillEnds()
        await ordersInKeptAudioStaySeparate()
        await onlyQuietOrTheNameSeparatesKeptWords()
        await questionMarkStaysWithItsQuestion()
        await keptAudioReachesTheRecogniserInOrder()
        await robinsVoiceIsNotKept()
        await silentRecogniserDoesNotKeepRobinWaiting()
        await aFailedRecogniserLosesNoWord()
        await anOrderThatIsTooOldIsNotSentInPart()
        await anOrderSentJustBeforeAFailureIsNotHeardAgain()
        await aSecondFailureLosesNoWord()
        await onlyTheOpenOrderHasToBeInTheKeptAudio()
        await quietBeforeAnOrderDoesNotMakeItTooOld()
        await anOrderHeardAgainWithoutTheNameIsNotSentInPart()
        await anOrderAfterAPauseIsWhole()
        await lateFinalIsNotASecondOrder()
        await speakerGoingOnDoesNotHoldTheOrder()
        await theSentenceIsSentAfterTheSettingsPause()
        await aClosedAnswerIsNotSaid()
        await otherSpeechIsSaidInFull()
        await aNewSampleTakesThePlaceOfTheOld()
        await anOrderRobindCannotTakeIsReported()
        await anOrderWithoutASignOfItIsLost()
        await bannersWaitForRobind()
        aCardButtonCanBePressedByVoiceOver()
        bannerOnScreenIsReportedOnce()
        repeatedBannersAreStillReported()
        await englishTranscriptsCarryNoLanguage()
        await aTranscriptSaysTheLanguageItWasHeardIn()
        await whatAnOlderRecogniserSaysIsNotSentUnderTheNewLanguage()
        await anAnswerInAnotherLanguageNeedsAVoiceOfIt()
        failed += await voiceLanguageTests()
        print(failed == 0 ? "all passed" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
        #endif
    }

    /// Feeds 20 ms frames of one level at 16 kHz. Returns the time after the last one.
    private static func feed(_ t: EnergyTracker, _ level: Float, seconds: Double, from: Double) -> Double {
        let frame = [Float](repeating: level, count: 320)
        var now = from
        for _ in 0..<Int(seconds * 50) {
            now += 20
            t.feed(frame, count: 320, rate: 16_000, arrivalMs: now)
        }
        return now
    }

    static func steadySoundDoesNotHideTheEndOfSpeech() {
        let t = EnergyTracker()
        var now = feed(t, 0.03, seconds: 10, from: 0)       // music at twice the lowest threshold
        now = feed(t, 0.15, seconds: 2, from: now)          // a command over it
        let spoken = now
        _ = feed(t, 0.03, seconds: 0.5, from: now)
        check(t.speechEndMs == spoken, "speech over a steady sound ends when the speech ends")
    }

    static func gapsInSpeechStaySpeech() {
        let t = EnergyTracker()
        var now = 0.0
        for _ in 0..<200 {                                  // a minute of talk: syllables with short dips
            now = feed(t, 0.08, seconds: 0.24, from: now)
            now = feed(t, 0.004, seconds: 0.06, from: now)
        }
        now = feed(t, 0.03, seconds: 0.24, from: now)       // the last word, said more softly
        check(t.speechEndMs == nil, "a long talk does not make softer words count as quiet")
    }

    /// Ears with the text of every transcript message it sends.
    private final class Heard: @unchecked Sendable { var texts: [String] = [] }
    private static func ears() -> (Ears, Heard) {
        let d = Daemon(), h = Heard()
        d.onTranscriptSent = { h.texts.append($0) }
        return (Ears(daemon: d, audioFile: nil), h)
    }

    static func finalWithoutQuietClosesTheUtterance() async {
        let (e, h) = ears()
        e.handle("Robin open Mail", final: true)            // no speech end: the room is loud
        try? await Task.sleep(for: .milliseconds(1000))
        e.handle("please", final: true)                     // still talking
        try? await Task.sleep(for: .milliseconds(1000))
        check(h.texts == ["Robin open Mail", "Robin open Mail please"], "new words within 1.5 s keep the utterance open")
        try? await Task.sleep(for: .milliseconds(1000))
        e.handle("lovely weather", final: false)
        check(h.texts.last == "lovely weather" && h.texts.count == 4, "a final with nothing after it closes the utterance")
    }

    /// Music with a beat: 250 ms louder, 250 ms softer. The recogniser's final comes at any point of the beat.
    static func beatDoesNotKeepTheUtteranceOpen() async {
        let all = (0..<20).map { _ in ears() }
        let frames = [Float(0.06), 0.025].map { [Float](repeating: $0, count: 320) }
        func beat(_ i: Int, _ n: Int, _ t: Double) {        // 20 ms frame n, each Ears 25 ms further into the beat
            let frame = frames[(n * 20 + i * 25) % 500 < 250 ? 0 : 1]
            all[i].0.hear(frame, count: 320, rate: 16_000, arrivalMs: t)
        }
        let start = nowMs()
        for i in all.indices { for n in 0..<500 { beat(i, n, start - Double(500 - n) * 20) } }
        var n = 500
        func play(until end: Double) async {
            while nowMs() < end {
                while start + Double(n - 500) * 20 <= nowMs() { for i in all.indices { beat(i, n, start + Double(n - 500) * 20) }; n += 1 }
                try? await Task.sleep(for: .milliseconds(5))
            }
        }
        await play(until: nowMs() + 100)
        for (e, _) in all { e.handle("Robin quit Mail", final: true) }
        await play(until: nowMs() + 2500)
        for (e, _) in all { e.handle("lovely weather", final: false) }
        let closed = all.filter { $0.1.texts.last == "lovely weather" }.count
        check(closed == all.count, "a final over music with a beat closes the utterance (\(closed) of \(all.count))")
    }

    static func pausedWordsAreNotJoinedToLaterOnes() {
        let (e, h) = ears()
        e.handle("Robin quit Mail", final: true)
        e.setPaused(true)
        e.handle("now", final: true)                        // the recogniser finishes what it had
        e.setPaused(false)
        e.handle("lovely weather", final: false)
        check(h.texts == ["Robin quit Mail", "lovely weather"], "words from before a pause are gone after it")
    }

    /// What robind gets from one Ears, read from a real socket at ROBIN_SOCKET.
    final class Wire: @unchecked Sendable {
        private let lock = NSLock()
        private var got: [[String: Any]] = []
        private var conn: Int32 = -1
        private var reads = true
        let daemon = Daemon()
        /// robind reads nothing while it is off.
        var reading: Bool { get { lock.withLock { reads } } set { lock.withLock { reads = newValue } } }
        func send(_ m: [String: Any]) {
            let b = try! JSONSerialization.data(withJSONObject: m), n = UInt32(b.count)
            try? FileHandle(fileDescriptor: lock.withLock { conn }).write(contentsOf: Data([UInt8(n >> 24), UInt8(n >> 16 & 255), UInt8(n >> 8 & 255), UInt8(n & 255)]) + b)
        }
        /// robind ends, and the next one is there at once.
        @MainActor func restart() async {
            await withCheckedContinuation { c in
                daemon.onConnect = { [daemon] in daemon.onConnect = nil; c.resume() }
                _ = Darwin.shutdown(lock.withLock { conn }, SHUT_RDWR)
            }
        }
        var typedIDs: [String] {
            lock.withLock { got.compactMap { $0["type"] as? String == "typed" ? $0["id"] as? String : nil } }
        }
        var transcripts: [[String: Any]] { lock.withLock { got.filter { $0["type"] as? String == "transcript" } } }
        var refinementFrames: [[String: Any]] {
            lock.withLock {
                got.filter { ($0["type"] as? String == "transcript" && $0["final"] as? Bool == true) ||
                    $0["type"] as? String == "transcript_better" }
            }
        }
        var speechFrames: [[String: Any]] {
            lock.withLock { got.filter { ["transcript", "held_transcript", "voice"].contains($0["type"] as? String ?? "") } }
        }
        var listenFrames: [[String: Any]] { lock.withLock { got.filter { $0["type"] as? String == "listen" } } }
        /// What robind hears of the speech, such as "an.l1 true".
        var spoke: [String] {
            lock.withLock { got.filter { $0["type"] as? String == "spoke" }.map { "\($0["id"] as? String ?? "") \($0["ok"] as? Bool ?? false)" } }
        }

        var banners: [String] { lock.withLock { got.compactMap { $0["type"] as? String == "notification" ? $0["title"] as? String : nil } } }

        /// `before`: done while robind is not there yet.
        init(before: @MainActor (Daemon) -> Void = { _ in }) async {
            // Never the socket of the Robin in use.
            guard let path = ProcessInfo.processInfo.environment["ROBIN_SOCKET"], !path.isEmpty else {
                check(false, "ROBIN_SOCKET is set: run scripts/test-app.sh"); return
            }
            unlink(path)
            let s = socket(AF_UNIX, SOCK_STREAM, 0)
            var a = sockaddr_un()
            a.sun_family = sa_family_t(AF_UNIX)
            withUnsafeMutableBytes(of: &a.sun_path) { $0.copyBytes(from: Array(path.utf8.prefix(100))) }
            let ok = withUnsafePointer(to: &a) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(s, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
            }
            guard ok == 0, listen(s, 1) == 0 else { check(false, "the test socket opens"); return }
            Thread.detachNewThread { [self] in
                while true {
                    let c = accept(s, nil, nil)
                    if c < 0 { return }
                    lock.withLock { conn = c }
                    let f = FileHandle(fileDescriptor: c)
                    while let h = try? f.read(upToCount: 4), h.count == 4,
                          let b = try? f.read(upToCount: h.reduce(0) { $0 << 8 | Int($1) }),
                          let m = (try? JSONSerialization.jsonObject(with: b)) as? [String: Any] {
                        lock.withLock { got.append(m) }
                        while !reading { usleep(5000) }
                    }
                    close(c)
                }
            }
            await before(daemon)
            await withCheckedContinuation { c in
                daemon.onConnect = { [daemon] in daemon.onConnect = nil; c.resume() }
                daemon.start(spawn: false)
            }
        }
    }

    #if ROBIN_COMPATIBILITY_TESTS
    @available(macOS 26, *)
    @MainActor static func speechRefinement() async {
        await speechRefinementAssets()
        let wire = await Wire()
        let language = VoiceLanguageController(tongues: Tongues(), models: NoSpeechModels(), systemLanguage: "en")
        guard let files = RobinFiles.test() else { check(false, "isolated settings path"); return }
        let settings = SettingsModel(files: files, language: language)
        let fixture = URL(fileURLWithPath: "native/macos/Robin/Tests/settings_state.json")
        guard let encoded = try? Data(contentsOf: fixture),
              var state = (try? JSONSerialization.jsonObject(with: encoded)) as? [String: Any],
              var values = state["settings"] as? [String: Any] else {
            check(false, "settings fixture is readable")
            return
        }
        let initial = Data(#"{"future_option":true}"#.utf8)
        do { try initial.write(to: files.settings) }
        catch { check(false, "settings fixture writes to the temporary home"); return }
        settings.connected()
        state["type"] = "settings_state"
        settings.voiceRefinementStatus = .ready("en-IN")
        settings.receive(state)
        check(settings.voiceAccuracy == nil && !settings.canSelectVoiceAccuracy(true), "older helper cannot enable refinement")
        values["voice_accuracy"] = ["value": "apple", "source": "default"]
        state["settings"] = values
        settings.receive(state)
        check(settings.voiceAccuracy == .apple && settings.canSelectVoiceAccuracy(true), "compatible settings allow explicit selection")
        values["voice_accuracy"] = ["value": "BEST", "source": "file"]
        state["settings"] = values
        settings.receive(state)
        check(settings.voiceAccuracy == nil && !settings.canSelectVoiceAccuracy(true), "unknown choice cannot enable refinement")
        values["voice_accuracy"] = ["value": "apple", "source": "default"]
        state["settings"] = values
        settings.receive(state)
        settings.voiceRefinementStatus = .missing("en-IN")
        check(!settings.canSelectVoiceAccuracy(true), "missing exact locale cannot enable refinement")
        settings.selectVoiceAccuracy(true)
        check((try? Data(contentsOf: files.settings)) == initial, "reading settings or a refused selection writes nothing")
        settings.voiceRefinementStatus = .ready("en-IN")
        settings.set(.voiceAccuracy, .text("best"), bySpeech: true)
        check(settings.text(.voiceAccuracy) == "apple", "a spoken settings message cannot opt in")
        settings.send = { [weak settings] request in
            guard request["type"] as? String == "settings_reload",
                  let disk = try? SettingsFile.read(files.settings),
                  let selected = disk.json["voice_accuracy"] as? String else { return }
            var response = state
            var reported = values
            reported["voice_accuracy"] = ["value": selected, "source": "file"]
            response["settings"] = reported
            response["settings_file"] = ["state": "ok", "in_use": "file", "rev": disk.rev]
            response["reply_to"] = request["id"]
            settings?.receive(response)
        }
        @MainActor func checkSaveConfirmation(_ choice: String, after select: () -> Void) async {
            select()
            guard case .saving = settings.notes[.voiceAccuracy] else {
                check(false, "\(choice) save did not start")
                return
            }
            let (notes, continuation) = AsyncStream<Note>.makeStream()
            // The model reports Saved only after the reload reply confirms the written revision.
            settings.valuesChanged = { [weak settings] in
                guard let note = settings?.notes[.voiceAccuracy] else { return }
                if case .saving = note { return }
                continuation.yield(note)
            }
            let timeout = Task {
                try? await Task.sleep(for: .seconds(5))
                continuation.finish()
            }
            defer {
                timeout.cancel()
                settings.valuesChanged = {}
            }
            var acknowledgments = notes.makeAsyncIterator()
            let note = await acknowledgments.next()
            check(note == .saved, note == nil ? "\(choice) save confirmation timed out after 5 seconds" : "helper confirms \(choice) save")
        }
        await checkSaveConfirmation("best") {
            settings.selectVoiceAccuracy(true)
            check(settings.voiceAccuracy == .apple, "selection waits for the helper to confirm the file")
        }
        let saved = try? SettingsFile.read(files.settings)
        check(settings.voiceAccuracy == .best && saved?.json["voice_accuracy"] as? String == "best" &&
              saved?.json["future_option"] as? Bool == true, "selection saves and applies while preserving unknown settings")
        await checkSaveConfirmation("apple") {
            settings.selectVoiceAccuracy(false)
            check(settings.voiceAccuracy == .apple, "turning the switch off stops refinement before the save replies")
        }
        let disabled = try? SettingsFile.read(files.settings)
        check(disabled?.json["voice_accuracy"] as? String == "apple", "off is saved")
        check(disabled?.json["future_option"] as? Bool == true, "turning the switch off preserves unknown settings")

        let original = "Robin write to Parvati the meeting starts now"
        let candidate = "Robin write to Parvati the meeting starts tomorrow"
        let words: [Ears.Part] = [(original, 0.01, 0.36)]
        let probe = RefinementProbe()
        wire.daemon.onTranscriptSent = { if $0 == candidate { probe.sentCorrectionAsPrimary() } }
        let fixtureRecognition: @Sendable (String, RefinementAudio) async throws -> String? = { locale, audio in
            probe.started()
            guard locale == "en-IN", audio.duration > 0.3, audio.duration < 0.7 else { return nil }
            var audibleFrames: AVAudioFrameCount = 0
            try audio.feed { buffer in
                if buffer.int16ChannelData?[0][0] == 900 { audibleFrames += buffer.frameLength }
            }
            return audibleFrames > 4_800 ? candidate : nil
        }

        for mode in ["missing", "other region", "non-English", "off", "available", "resumed", "reply", "room talk", "short",
                     "legacy", "expired", "disabled", "disconnected", "failure", "echo"] {
            let gate = RefinementGate()
            let preparations = probe.preparations
            let blocked = ["disabled", "disconnected", "failure"].contains(mode)
            let backend = SpeechRefinementBackend(available: { mode != "missing" && $0 == "en-IN" }, prepare: { locale in
                probe.prepared()
                return .init { audio in
                    if blocked {
                        probe.started()
                        await gate.wait()
                        if mode == "failure" { throw SpeechRefinementBackend.Failure.audio }
                        return candidate
                    }
                    return try await fixtureRecognition(locale, audio)
                }
            })
            let ears = Ears(daemon: wire.daemon, audioFile: nil, usesLegacy: mode == "legacy",
                            refinementBackend: backend, refinementNames: ["Parvati"])
            let locale = mode == "other region" ? "en-GB" : mode == "non-English" ? "fr-FR" : "en-IN"
            let id = ears.installHeldAnalyzerFixture(locale: locale, finalize: { _ in true })
            ears.configureRefinement(mode == "off" ? .apple : .best, checkAvailability: true)
            for _ in 0..<40 where ears.refinementStatus == .checking {
                try? await Task.sleep(for: .milliseconds(5))
            }
            if mode == "legacy" {
                check(ears.refinementStatus == .unsupported && probe.preparations == preparations,
                      "legacy voice cannot prepare refinement")
                continue
            }
            let from = wire.refinementFrames.count
            let text: String
            switch mode {
            case "reply", "room talk": text = "Write to Parvati the meeting starts now"
            case "short": text = "Robin say hello"
            default: text = original
            }
            let attemptsBefore = probe.count
            if mode == "reply" {
                wire.send(["type": "task_state", "id": "fixture", "phase": "working"])
                for _ in 0..<30 where wire.daemon.refinementContext?.activeTask != true {
                    try? await Task.sleep(for: .milliseconds(5))
                }
            }
            if mode == "echo" { wire.daemon.setSpeaking(true) }
            let start = nowMs() - 550
            for i in 1...4 {
                let arrival = start + Double(i * 100)
                hear(ears, 0.2, at: arrival)
                ears.yield(piece(900), arrivalMs: arrival)
            }
            ears.handle(text, final: false, parts: [(text, 0.01, 0.36)], from: locale, recognizerID: id)
            hear(ears, 0, at: start + 500)
            ears.yield(piece(0), arrivalMs: start + 500)
            try? await Task.sleep(for: .milliseconds(35))
            check(wire.refinementFrames.count == from, "\(mode) correction does not overtake its final")
            if ["off", "missing", "other region", "non-English"].contains(mode) {
                check(probe.preparations == preparations, "\(mode) prepares no model")
            }
            if blocked || ["available", "resumed", "reply", "expired"].contains(mode) {
                check(probe.count == attemptsBefore + 1, "\(mode) starts during the pause")
            } else {
                check(probe.count == attemptsBefore, "\(mode) starts no optional recognition")
            }
            if mode == "resumed" {
                let arrival = nowMs()
                hear(ears, 0.2, at: arrival)
                ears.yield(piece(900), arrivalMs: arrival)
            }
            let wait = mode == "expired" ? 690 : mode == "resumed" ? 620 : 465
            try? await Task.sleep(for: .milliseconds(wait))
            for i in 1...2 {
                let arrival = mode == "resumed" ? nowMs() - Double(2 - i) * 100 : start + Double(500 + i * 100)
                hear(ears, 0, at: arrival)
                ears.yield(piece(0), arrivalMs: arrival)
            }
            ears.handle(text, final: true, parts: text == original ? words : [(text, 0.01, 0.36)],
                        from: locale, recognizerID: id)
            switch mode {
            case "disabled":
                ears.configureRefinement(.apple, checkAvailability: true)
                await gate.release()
            case "disconnected":
                for _ in 0..<30 where wire.refinementFrames.count == from { try? await Task.sleep(for: .milliseconds(5)) }
                await wire.restart()
                ears.daemonConnectionChanged()
                await gate.release()
            case "failure":
                await gate.release()
            default: break
            }
            let expected = ["available", "reply", "disabled", "failure"].contains(mode) ? 2 : 1
            for _ in 0..<30 where wire.refinementFrames.count < from + expected {
                try? await Task.sleep(for: .milliseconds(5))
            }
            let frames = Array(wire.refinementFrames.dropFirst(from))
            check(frames.count == expected && frames.first?["text"] as? String == text,
                  "\(mode) keeps primary text and sends the expected number of frames")
            if frames.count == 2 {
                let primary = frames[0], better = frames[1]
                let replacement = mode == "disabled" || mode == "failure" ? "" : candidate
                check(primary["refining"] as? String == "en-IN" && primary["lang"] == nil &&
                      better["type"] as? String == "transcript_better" && better["lang"] as? String == "en-IN" &&
                      better["utterance"] as? Int == primary["utterance"] as? Int &&
                      better["t_heard"] as? Double == primary["t_heard"] as? Double &&
                      better["text"] as? String == replacement, "\(mode) binds correction or release to the final and exact locale")
            } else if mode == "disconnected" {
                check(frames.first?["refining"] as? String == "en-IN", "old connection advertised before it closed")
            } else {
                check(frames.first?["refining"] == nil, "\(mode) does not advertise refinement")
            }
            if mode == "reply" {
                wire.send(["type": "task_state", "id": "fixture", "phase": "done"])
                for _ in 0..<30 where wire.daemon.refinementContext?.activeTask == true {
                    try? await Task.sleep(for: .milliseconds(5))
                }
            }
            if mode == "echo" { wire.daemon.setSpeaking(false) }
        }
        check(probe.primaryCorrections == 0, "correction never reaches the ordinary transcript callback")
        check(SpeechRefinementText.accept("Robin write the meeting starts tomorrow", original: original,
                                          names: ["Parvati"]) == nil, "keeps a name heard by the first pass")
        check(SpeechRefinementText.accept("Don't send it.", original: original, names: ["Parvati"]) == "Don't send it.",
              "a short refusal can correct the first pass")
        check(SpeechRefinementText.accept("Robin yes please", original: "Robin please send the draft", names: []) == nil,
              "standalone affirmatives cannot become corrections")
        check(SpeechRefinementText.accept("send send send send", original: original, names: []) == nil,
              "rejects repetitive output")
    }

    @available(macOS 26, *)
    @MainActor private static func speechRefinementAssets() async {
        for status in [AssetInventory.Status.supported, .installed] {
            let local = await SpeechRefinementBackend.assetsReady(status: status) { false }
            check(local, "\(status) with no download request permits the local model")
            let pending = await SpeechRefinementBackend.assetsReady(status: status) { true }
            check(!pending, "\(status) with a download request cannot use the model")
        }
        let probe = RefinementProbe()
        for status in [AssetInventory.Status.unsupported, .downloading] {
            let ready = await SpeechRefinementBackend.assetsReady(status: status) {
                probe.started()
                return false
            }
            check(!ready, "\(status) refuses the model even without a download request")
        }
        check(probe.count == 0, "unavailable models skip the download check")
        let failed = await SpeechRefinementBackend.assetsReady(status: .supported) {
            throw SpeechRefinementBackend.Failure.assets
        }
        check(!failed, "a failed download check cannot use the model")
        let cancelled = await Task {
            await SpeechRefinementBackend.assetsReady(status: .supported) {
                withUnsafeCurrentTask { $0?.cancel() }
                return false
            }
        }.value
        check(!cancelled, "cancellation during the download check discards its result")
    }

    private final class RefinementProbe: @unchecked Sendable {
        private let lock = NSLock()
        private var attempts = 0
        private var preparedModels = 0
        private var corrections = 0
        var count: Int { lock.withLock { attempts } }
        var primaryCorrections: Int { lock.withLock { corrections } }
        var preparations: Int { lock.withLock { preparedModels } }
        func prepared() { lock.withLock { preparedModels += 1 } }
        func started() { lock.withLock { attempts += 1 } }
        func sentCorrectionAsPrimary() { lock.withLock { corrections += 1 } }
    }

    private actor RefinementGate {
        private var released = false
        private var waiter: CheckedContinuation<Void, Never>?

        func wait() async {
            guard !released else { return }
            await withCheckedContinuation { waiter = $0 }
        }

        func release() {
            released = true
            waiter?.resume()
            waiter = nil
        }
    }
    #endif

    /// 100 ms of audio as the recogniser takes it, every sample `value`.
    private static func piece(_ value: Int16) -> AVAudioPCMBuffer {
        let f = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: true)!
        let b = AVAudioPCMBuffer(pcmFormat: f, frameCapacity: 1600)!
        b.frameLength = 1600
        for i in 0..<1600 { b.int16ChannelData![0][i] = value }
        return b
    }
    private static func hear(_ e: Ears, _ level: Float, at t: Double) {
        e.hear([Float](repeating: level, count: 1600), count: 1600, rate: 16_000, arrivalMs: t)
    }

    /// "Robin open Google … Chrome" said while the vocabulary loads, 3 s ago.
    static func nothingEndsWhileKeptAudioIsQueued() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        let old = e.keepAudio(), n = e.keepAudio()          // the first model failed, the second loads
        let start = nowMs() - 4000
        for i in 0..<40 {
            hear(e, i < 10 ? 0.2 : 0, at: start + Double(i + 1) * 100)
            e.yield(piece(0))
        }
        let (_, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        e.handle("Robin open Google", final: true)
        e.took(3.9, by: n)                                  // one piece is still queued
        e.took(4, by: old)
        hear(e, 0, at: nowMs())
        try? await Task.sleep(for: .milliseconds(1700))
        check(w.transcripts.count == 1 && w.transcripts[0]["final"] as? Bool == false && w.transcripts[0]["t_speech_end"] is NSNull,
              "a final from kept audio ends nothing and carries no speech end")
        e.took(4, by: n)
        hear(e, 0, at: nowMs())
        e.handle("Chrome", final: true)
        check(!w.transcripts.contains { $0["final"] as? Bool == true }, "nor does the next one, just after the queue is empty")
        try? await Task.sleep(for: .milliseconds(1800))
        let last = w.transcripts.last
        check(last?["text"] as? String == "Robin open Google Chrome" && last?["final"] as? Bool == true, "then the whole order is sent")
        check((last?["t_speech_end"] as? Double).map { abs($0 - start - 1000) < 1 } ?? false, "with the time the speaker stopped")
        check(w.transcripts.dropLast().allSatisfy { $0["t_speech_end"] is NSNull }, "which no earlier message had")
    }

    /// Music hides the quiet, so only the recogniser's own final can end it, and that came while audio was queued.
    static func keptOrderOverMusicStillEnds() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        let n = e.keepAudio()
        e.yield(piece(0))
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        e.handle("Robin open Notes", final: true)
        try? await Task.sleep(for: .milliseconds(1700))
        e.took(0.1, by: n)
        try? await Task.sleep(for: .milliseconds(1800))
        check(w.transcripts.map { $0["final"] as? Bool } == [false, true], "a final from kept audio closes the utterance once the queue is empty")
    }

    /// The recogniser's finals, each first as a result that is not final.
    private static func kept(_ finals: [[Ears.Part]]) async -> (before: Int, sent: [[String: Any]], heardFrom: Double) {
        await kept(results: finals.flatMap { [($0, false), ($0, true)] })
    }

    /// Hands the results to an Ears whose 10 s of kept audio are queued, then empties the queue.
    private static func kept(results: [([Ears.Part], final: Bool)]) async -> (before: Int, sent: [[String: Any]], heardFrom: Double) {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        let n = e.keepAudio()
        for _ in 0..<100 { e.yield(piece(0)) }
        let start = nowMs() - 10_000
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        for (r, final) in results { e.handle(r.map(\.text).joined(), final: final, parts: r) }
        try? await Task.sleep(for: .milliseconds(100))
        let before = w.transcripts.filter { $0["final"] as? Bool == true }.count
        e.took(10, by: n)
        try? await Task.sleep(for: .milliseconds(1800))
        return (before, w.transcripts.filter { $0["final"] as? Bool == true }, start)
    }

    static func ordersInKeptAudioStaySeparate() async {
        let r = await kept([[("Robin, open ", 0.2, 1.5), ("Notes", 1.5, 1.9)], [(" Robin, open ", 4.2, 5.2), ("Notes", 5.2, 5.8)],
                            [(" and I will be there", 8.0, 9.0)]])
        check(r.before == 0, "no order is sent as final while audio is queued")
        check(r.sent.map { $0["text"] as? String } == ["Robin, open Notes", "Robin, open Notes", "and I will be there"],
              "an order, the same again and later talk are three utterances")
        let ends = r.sent.prefix(2).map { ($0["t_speech_end"] as? Double ?? 0) - r.heardFrom }
        check(zip(ends, [1900, 5800]).allSatisfy { abs($0 - $1) < 200 }, "each with the time it was said")
    }

    static func onlyQuietOrTheNameSeparatesKeptWords() async {
        var r = await kept([[("Robin, open ", 0.2, 1.5), ("Notes ", 1.5, 1.9), ("Robin, open ", 2.7, 3.7), ("Calculator", 3.7, 4.5)]])
        check(r.sent.map { $0["text"] as? String } == ["Robin, open Notes", "Robin, open Calculator"], "two orders in one result are two utterances")
        r = await kept([[("Robin, open ", 0.2, 1.0), ("Notes", 2.5, 3.1)]])
        check(r.sent.map { $0["text"] as? String } == ["Robin, open Notes"], "an unsure time inside a result does not cut an order")
        r = await kept([[("Robin", 0.2, 1.2)], [(" open ", 2.9, 3.0), ("Google", 3.0, 3.5)], [(" Chrome", 3.8, 4.2)]])
        check(r.sent.map { $0["text"] as? String } == ["Robin open Google Chrome"], "a lone name keeps the order after it, and a short pause cuts nothing")
    }

    /// The recogniser sends the "?" on its own, with a time after the quiet, or in front of the next words.
    static func questionMarkStaysWithItsQuestion() async {
        let q: [Ears.Part] = [("Robin, did I ", 0.2, 1.1), ("miss anything", 1.1, 1.9)]
        let mark: Ears.Part = ("?", 3.4, 4.1)
        let order: [Ears.Part] = [(" Robin, open ", 4.2, 5.2), ("Notes", 5.2, 5.8)]
        for (how, results) in [("alone", [(q, true), ([mark], false), ([mark], true), (order, true)]),
                               ("that comes twice", [(q, true), ([mark], true), ([mark], true), (order, true)]),
                               ("that never becomes final", [(q, true), ([mark], false), (order, false), (order, true)]),
                               ("before the next order", [(q, true), ([mark] + order, false), ([mark] + order, true)]),
                               ("after its question in one result", [(q + [mark] + order, true)])] {
            let r = await kept(results: results)
            check(r.sent.map { $0["text"] as? String } == ["Robin, did I miss anything?", "Robin, open Notes"],
                  "a question mark \(how) stays with its question, and the order after it is a second utterance")
        }
        let (e, h) = ears()
        e.handle("Robin", final: true)
        try? await Task.sleep(for: .milliseconds(1700))     // closed
        e.handle(".", final: true)
        try? await Task.sleep(for: .milliseconds(1700))
        check(h.texts == ["Robin", "Robin"], "a full stop that comes after its utterance is not another one (\(h.texts))")
    }

    static func robinsVoiceIsNotKept() async {
        let d = Daemon()
        let e = Ears(daemon: d, audioFile: nil)
        _ = e.keepAudio()
        e.yield(piece(900))
        d.setSpeaking(true); e.yield(piece(900))
        d.setSpeaking(false); e.yield(piece(900))           // the room still sounds
        try? await Task.sleep(for: .milliseconds(600)); e.yield(piece(900))
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        d.setSpeaking(true); e.yield(piece(900))            // live: the text carries `speaking`
        cont.finish()
        var levels: [Int] = []
        for await i in stream { let b = i.buffer; withExtendedLifetime(b) { levels.append(Int(b.int16ChannelData![0][1599])) } }
        check(levels == [900, 0, 0, 900, 900], "Robin's own voice is silence in the kept audio (\(levels))")
    }

    static func keptAudioReachesTheRecogniserInOrder() async {
        let e = ears().0
        _ = e.keepAudio()
        for _ in 0..<5 { e.yield(piece(900)) }
        e.setPaused(true); e.setPaused(false)               // said before a pause: not for the recogniser
        for i in 0..<200 { e.yield(piece(Int16(i))) }     // 20 s
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        e.yield(piece(200))
        cont.finish()
        var levels: [Int] = []
        for await i in stream {
            let b = i.buffer                                // the samples live as long as this
            withExtendedLifetime(b) { levels.append(Int(b.int16ChannelData![0][0])) }
        }
        check(levels == Array(50...200), "the last 15 s of kept audio, then the live audio (\(levels.count) pieces)")
    }

    /// The recogniser never says how far it is.
    static func silentRecogniserDoesNotKeepRobinWaiting() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        e.behindMaxMs = 300
        _ = e.keepAudio()
        e.yield(piece(0))
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        for level: Float in [0, 0, 0, 0, 0.2, 0.2, 0, 0, 0] {
            try? await Task.sleep(for: .milliseconds(100))
            if level > 0 { e.handle("Robin open Mail", final: false) }
            hear(e, level, at: nowMs())
        }
        try? await Task.sleep(for: .milliseconds(100))
        check(w.transcripts.contains { $0["t_speech_end"] is Double }, "after the limit an order is answered as usual")
    }

    private static func levels(_ s: AsyncStream<AnalyzerInput>, _ c: AsyncStream<AnalyzerInput>.Continuation) async -> [Int] {
        c.finish()
        var out: [Int] = []
        for await i in s { let b = i.buffer; withExtendedLifetime(b) { out.append(Int(b.int16ChannelData![0][0])) } }
        return out
    }

    /// The recogniser ends by itself in the middle of "Robin open Google Chrome".
    static func aFailedRecogniserLosesNoWord() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        _ = e.keepAudio()
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        for i in 1...20 { e.yield(piece(Int16(i))) }
        e.handle("Robin open Mail", final: true, parts: [("Robin open Mail", 0.2, 1.2)])
        try? await Task.sleep(for: .milliseconds(1700))     // sent
        for i in 21...40 { e.yield(piece(Int16(i))); hear(e, 0.2, at: nowMs()) }
        e.handle("Robin open Google", final: false, parts: [("Robin open Google", 2.3, 3.5)])
        e.recogniserFailed()
        for i in 41...50 { e.yield(piece(Int16(i))) }
        for _ in 0..<12 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        func finals() -> [String?] { w.transcripts.filter { $0["final"] as? Bool == true }.map { $0["text"] as? String } }
        check(finals() == ["Robin open Mail"], "without a recogniser half an order is not sent (\(finals()))")
        let n = e.keepAudio(goOn: true)
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        let again = await levels(stream, cont)
        check(again == Array(19...50), "the next recogniser hears the open sentence again, and nothing of the one before it (\(again))")
        e.handle("Robin open Google Chrome", final: true, parts: [("Robin open Google Chrome", 0.5, 2.4)])
        e.took(3.2, by: n)
        try? await Task.sleep(for: .milliseconds(1800))
        check(finals() == ["Robin open Mail", "Robin open Google Chrome"], "and the order is sent once and whole (\(finals()))")
        check(Set(w.transcripts.dropFirst(2).compactMap { $0["utterance"] as? Int }).count == 1, "under the number it had, so robind cannot run it twice")
    }

    /// Its first words are older than the audio that is kept.
    static func anOrderThatIsTooOldIsNotSentInPart() async {
        let w = await Wire()
        nonisolated(unsafe) var told = 0
        w.daemon.onNotHeard = { told += 1 }
        let e = Ears(daemon: w.daemon, audioFile: nil)
        _ = e.keepAudio()
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        for _ in 0..<20 { e.yield(piece(1)) }
        e.handle("Robin quit", final: false, parts: [("Robin quit", 0.5, 1.5)])
        e.recogniserFailed()
        for _ in 0..<135 { e.yield(piece(2)) }              // 15.5 s with those before
        try? await Task.sleep(for: .milliseconds(50))
        check(told == 0, "an order that can still be heard whole is waited for")
        for _ in 0..<20 { e.yield(piece(3)) }
        let n = e.keepAudio(goOn: true)
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        let again = await levels(stream, cont)
        check(!again.contains(1) && again.count < 20, "of an order that is too old the rest is not heard either (\(again.count))")
        e.took(Double(again.count) / 10, by: n)
        for _ in 0..<12 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        check(told == 1, "the user is told once (\(told))")
        check(!w.transcripts.contains { $0["final"] as? Bool == true }, "and no part of it is sent as an order")

        // One that the next recogniser hears nothing of.
        e.forceFinal = {}
        e.handle("Robin quit", final: false, parts: [("Robin quit", 0.1, 0.5)])
        hear(e, 0.2, at: nowMs())
        e.recogniserFailed()
        let last = e.keepAudio(goOn: true)
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        e.took(20, by: last)
        for _ in 0..<20 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        check(told == 2, "nor is one that the next recogniser did not hear passed over (\(told))")
    }

    private static func finals(_ w: Wire) -> [String?] {
        w.transcripts.filter { $0["final"] as? Bool == true }.map { $0["text"] as? String }
    }

    /// An Ears whose recogniser has worked through `kept` pieces of 100 ms, numbered from 1. `said`: Robin says the order
    /// was not heard.
    private static func running(kept: Int, said: @escaping () -> Void = {}) async -> (Wire, Ears) {
        let w = await Wire()
        w.daemon.onNotHeard = said
        let e = Ears(daemon: w.daemon, audioFile: nil)
        let n = e.keepAudio()
        for i in 0..<kept { hear(e, 0.2, at: nowMs()); e.yield(piece(Int16(i + 1))) }
        e.release(to: AsyncStream<AnalyzerInput>.makeStream().1)
        if kept > 0 { e.took(Double(kept) / 10, by: n) }
        return (w, e)
    }

    /// What the next recogniser gets, and its number.
    private static func next(_ e: Ears) async -> (audio: [Int], n: Int) {
        let n = e.keepAudio(goOn: true)
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        return (await levels(stream, cont), n)
    }

    /// The finalise that ends the order also ends the recogniser: no audio comes between the two.
    static func anOrderSentJustBeforeAFailureIsNotHeardAgain() async {
        let (w, e) = await running(kept: 0)
        for i in 1...20 { e.yield(piece(Int16(i))) }
        let order: [Ears.Part] = [("Robin open Mail", 0.2, 1.2)]
        e.forceFinal = { e.handle("Robin open Mail", final: true, parts: order) }
        hear(e, 0.2, at: nowMs())
        e.handle("Robin open Mail", final: false, parts: order)
        for _ in 0..<6 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        e.recogniserFailed()
        check(finals(w) == ["Robin open Mail"], "the order is sent before the recogniser fails (\(finals(w)))")
        let again = await next(e).audio
        check(again == [19, 20], "the next recogniser does not hear it, so it does not run twice (\(again))")
    }

    static func aSecondFailureLosesNoWord() async {
        let (_, e) = await running(kept: 0)
        for i in 1...20 { e.yield(piece(Int16(i))) }
        e.handle("Robin open", final: false, parts: [("Robin open", 0.2, 1.2)])
        e.recogniserFailed()
        _ = await next(e)
        for i in 21...25 { e.yield(piece(Int16(i))) }
        e.recogniserFailed()                                // before it heard any word
        let again = await next(e).audio
        check(again == Array(1...25), "the third recogniser hears the whole order too (\(again))")
    }

    static func onlyTheOpenOrderHasToBeInTheKeptAudio() async {
        nonisolated(unsafe) var told = 0
        // Two orders in one result: the first is sent, the second is open.
        var (w, e) = await running(kept: 45) { told += 1 }
        let two: [Ears.Part] = [("Robin, open ", 0.2, 1.5), ("Notes ", 1.5, 1.9), ("Robin, open ", 2.7, 3.7), ("Calc", 3.7, 4.4)]
        e.handle(two.map(\.text).joined(), final: true, parts: two)
        e.recogniserFailed()
        var again = await next(e).audio
        try? await Task.sleep(for: .milliseconds(50))
        check(finals(w) == ["Robin, open Notes"] && told == 0 && (20...27).contains(again.first ?? 0) && again.last == 45,
              "the open order is heard again, and the user is not asked to repeat it (told \(told), \(again.count) pieces)")

        // Talk, then the order in the same utterance: only the talk is older than the audio that is kept.
        (w, e) = await running(kept: 0) { told += 1 }
        for i in 1...180 { e.yield(piece(Int16(i))) }
        let talk: [Ears.Part] = [("So we went home.", 0.5, 2.0)]
        e.handle("So we went home.", final: true, parts: talk)
        e.handle("Robin, open Mail", final: false, parts: [("Robin, open Mail", 16.5, 17.8)])
        e.recogniserFailed()
        again = await next(e).audio
        try? await Task.sleep(for: .milliseconds(50))
        check(told == 0 && again == Array(31...180), "an order long after other talk is heard again (told \(told), \(again.count) pieces)")
    }

    /// The recogniser gives a result that is not final as one piece from the end of the one before it (measured: "Robin"
    /// said after 20 s of quiet comes with a start 22 s before its end).
    static func quietBeforeAnOrderDoesNotMakeItTooOld() async {
        nonisolated(unsafe) var told = 0
        var (w, e) = await running(kept: 0) { told += 1 }
        for i in 1...240 { e.yield(piece(Int16(i))) }
        e.handle("Robin", final: false, parts: [("Robin", 0, 22.9)])
        e.handle("Robin, open Mail", final: false, parts: [("Robin, open Mail", 0, 23.9)])
        e.recogniserFailed()
        let again = await next(e).audio
        try? await Task.sleep(for: .milliseconds(50))
        check(told == 0 && again.count >= 149 && again.last == 240, "an order after long quiet is heard again (told \(told), \(again.count) pieces)")

        // Talk and the order in one such result, over music. The next recogniser tells them apart.
        (w, e) = await running(kept: 0) { told += 1 }
        for _ in 0..<50 { e.yield(piece(1)) }
        hear(e, 0.2, at: nowMs())
        e.handle("Yes, sure. Robin, open", final: false, parts: [("Yes, sure. Robin, open", 0, 4.4)])
        e.recogniserFailed()
        let n = await next(e).n
        e.forceFinal = {}
        for r: [Ears.Part] in [[("Yes, sure", 0.2, 2.4)], [("Robin, open Mail", 3.4, 4.8)]] { e.handle(r[0].text, final: true, parts: r) }
        e.took(5, by: n)
        for _ in 0..<20 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        check(finals(w) == ["Yes, sure", "Robin, open Mail"] && told == 0, "the talk before an order is not taken for it (\(finals(w)), told \(told))")
    }

    /// "Robin, open" was heard when the recogniser failed. The next one makes something else of the same audio.
    static func anOrderHeardAgainWithoutTheNameIsNotSentInPart() async {
        let talk: [Ears.Part] = [("Yes, sure", 0.2, 0.9)]
        for (what, before, results, sent, tells) in [
            ("without the name", false, [[("open Mail", 2.4, 3.2)]], [""], 1),
            ("without the name, after other talk", true, [talk, [("open Mail", 2.4, 3.2)]], ["Yes, sure", ""], 1),
            ("not at all, after other talk", true, [talk], ["Yes, sure", ""], 1),
            ("whole, after other talk", true, [talk, [("Robin, open Mail", 2.1, 3.2)]], ["Yes, sure", "Robin, open Mail"], 0),
        ] as [(String, Bool, [[Ears.Part]], [String], Int)] {
            nonisolated(unsafe) var told = 0
            let (w, e) = await running(kept: 0) { told += 1 }
            for _ in 0..<40 { e.yield(piece(1)) }
            hear(e, 0.2, at: nowMs())
            if before { e.handle("Yes, sure.", final: true, parts: [("Yes, sure.", 0.2, 0.9)]) }
            e.handle("Robin, open", final: false, parts: [("Robin, open", 2.1, 2.8)])
            e.recogniserFailed()
            let n = await next(e).n
            e.forceFinal = {}
            for r in results { e.handle(r.map(\.text).joined(), final: true, parts: r) }
            e.took(4, by: n)
            for _ in 0..<20 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
            check(finals(w) == sent && told == tells, "an order heard again \(what): sent \(finals(w)), told \(told)")
        }

        // robind opened Mail on the pause, before the failure.
        nonisolated(unsafe) var told = 0, came = 0
        let (w, e) = await running(kept: 0) { told += 1 }
        w.daemon.onMessage = { _ in came += 1 }
        for _ in 0..<20 { e.yield(piece(1)) }
        hear(e, 0.2, at: nowMs())
        e.handle("Robin, open Mail", final: false, parts: [("Robin, open Mail", 0.2, 1.2)])
        for _ in 0..<50 where w.transcripts.isEmpty { try? await Task.sleep(for: .milliseconds(20)) }
        w.send(["type": "action", "id": "a1", "kind": "open_app"])
        for _ in 0..<50 where came == 0 { try? await Task.sleep(for: .milliseconds(20)) }
        e.recogniserFailed()
        let n = await next(e).n
        e.forceFinal = {}
        e.handle("open Mail", final: true, parts: [("open Mail", 0.5, 1.2)])
        e.took(2, by: n)
        for _ in 0..<20 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        check(came == 1 && finals(w).count == 1 && told == 0, "an order that ran already is not asked for again (told \(told))")
    }

    /// Paused and resumed while kept audio is queued.
    static func anOrderAfterAPauseIsWhole() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        let n = e.keepAudio()
        for _ in 0..<30 { e.yield(piece(1)) }
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        e.release(to: cont)
        e.setPaused(true); e.setPaused(false)
        for _ in 0..<20 { e.yield(piece(2)) }
        e.forceFinal = { e.handle("Robin quit Mail", final: true, parts: [("Robin quit Mail", 1, 2)]) }
        e.took(3, by: n)
        try? await Task.sleep(for: .milliseconds(300))
        e.handle("Robin open Notes", final: true, parts: [("Robin open Notes", 3.1, 4.4)])
        e.took(5, by: n)
        try? await Task.sleep(for: .milliseconds(1800))
        check(w.transcripts.filter { $0["final"] as? Bool == true }.map { $0["text"] as? String } == ["Robin open Notes"],
              "an order right after the resume is sent whole, and nothing from before the pause")
        let all = await levels(stream, cont)
        check(all == Array(repeating: 1, count: 30) + Array(repeating: 2, count: 20), "all its audio reached the recogniser")
    }

    /// "Robin open Mail", then quiet. The finalise returns, and its result comes `late` ms after that (nil: never).
    private static func finalised(resultAfter late: Int?) async -> [[String: Any]] {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        e.forceFinal = {
            Task {
                guard let late else { return }
                try? await Task.sleep(for: .milliseconds(late))
                e.handle("Robin open Mail", final: true)
            }
        }
        hear(e, 0.2, at: nowMs())
        e.handle("Robin open Mail", final: false)
        for _ in 0..<6 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        for _ in 0..<50 where w.transcripts.last?["final"] as? Bool != true { try? await Task.sleep(for: .milliseconds(100)) }
        try? await Task.sleep(for: .milliseconds(1700))     // a second utterance would be closed by now
        return w.transcripts
    }

    static func lateFinalIsNotASecondOrder() async {
        for late in [20, 500] {
            let sent = await finalised(resultAfter: late)
            check(sent.filter { $0["final"] as? Bool == true }.map { $0["text"] as? String } == ["Robin open Mail"]
                  && Set(sent.compactMap { $0["utterance"] as? Int }).count == 1,
                  "a final \(late) ms after the finalise returned gives one final and no second utterance")
        }
        let none = await finalised(resultAfter: nil)
        check(none.last?["text"] as? String == "Robin open Mail" && none.last?["final"] as? Bool == true, "without any final the order is still sent")
    }

    /// An order, 600 ms of quiet, then `results` arrive (ms after the finalise returned, text, final, start in the audio).
    /// Returns the texts of the finals, and how long after the finalise the first came.
    private static func goesOn(_ order: String, _ results: [(ms: Int, text: String, final: Bool, start: Double)]) async -> (finals: [String?], after: Double) {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        for _ in 0..<20 { e.yield(piece(0)) }               // 2 s of audio
        nonisolated(unsafe) var returned = 0.0
        e.forceFinal = {
            guard returned == 0 else { return }
            for r in results where r.ms <= 0 { e.handle(r.text, final: r.final, parts: [(r.text, r.start, r.start + 0.2)]) }
            returned = nowMs()
            Task {
                for r in results where r.ms > 0 {
                    try? await Task.sleep(for: .milliseconds(returned + Double(r.ms) - nowMs()))
                    e.handle(r.text, final: r.final, parts: [(r.text, r.start, r.start + 0.2)])
                }
            }
        }
        hear(e, 0.2, at: nowMs())
        e.handle(order, final: false, parts: [(order, 0.2, 1.2)])
        for _ in 0..<10 { try? await Task.sleep(for: .milliseconds(100)); hear(e, 0, at: nowMs()) }
        try? await Task.sleep(for: .milliseconds(2500))
        let f = w.transcripts.filter { $0["final"] as? Bool == true }
        return (f.map { $0["text"] as? String }, (f.first?["t_heard"] as? Double ?? .infinity) - returned)
    }

    static func speakerGoingOnDoesNotHoldTheOrder() async {
        var r = await goesOn("draw a circle", [(0, "draw a circle", true, 0.2), (0, "and", false, 1.9), (700, "and then we go home", true, 1.9)])
        check(r.finals == ["draw a circle", "and then we go home"] && r.after < 300,
              "an order is sent when it is complete, though the speaker goes on (\(Int(r.after)) ms)")
        r = await goesOn("Robin open Google", [(0, "Robin open Google", true, 0.2), (0, "Chrome", false, 1.3), (300, "Chrome", true, 1.3)])
        check(r.finals == ["Robin open Google Chrome"], "but the last word said before the finalise is waited for")
        r = await goesOn("Robin what is this", [(0, "Robin what is this", true, 0.2), (0, "?", false, 2.1), (100, "?", true, 2.1)])
        check(r.finals == ["Robin what is this?"], "and so is the question mark")
    }

    /// `text` said, then quiet: how many ms later the recogniser is told to finalise (nil: not within `within` ms).
    private static func finalisedAfter(_ text: String, pause: Double?, within: Double = 2700) async -> Double? {
        let (e, _) = ears()
        e.pauseMs = pause
        nonisolated(unsafe) var asked: Double?
        e.forceFinal = { asked = nowMs() }
        hear(e, 0.2, at: nowMs())
        e.handle(text, final: false)
        let start = nowMs()
        while nowMs() - start < within && asked == nil {
            try? await Task.sleep(for: .milliseconds(20))
            hear(e, 0, at: nowMs())
        }
        return asked.map { $0 - start }
    }

    /// `speech_pause_ms` and the words so far decide when the sentence is sent (Ears.quietMs).
    static func theSentenceIsSentAfterTheSettingsPause() async {
        func near(_ got: Double?, _ want: Double) -> Bool { got.map { $0 >= want - 60 && $0 <= want + 450 } ?? false }
        let task = "Robin make a new note that says milk"
        let plain = await finalisedAfter(task, pause: nil)
        check(near(plain, 700), "a task is sent after 700 ms without a setting (\(plain.map { Int($0) } ?? -1) ms)")
        let slow = await finalisedAfter(task, pause: 1500)
        check(near(slow, 1500), "and after the setting when there is one (\(slow.map { Int($0) } ?? -1) ms)")
        let open = await finalisedAfter("Robin open Notes", pause: 1500)
        check(near(open, 400), "an exact open is not slowed by it (\(open.map { Int($0) } ?? -1) ms)")
        let quit = await finalisedAfter("Robin quit Mail", pause: 400)
        check(near(quit, 700), "a quit waits 700 ms at the shortest setting (\(quit.map { Int($0) } ?? -1) ms)")
        let more = await finalisedAfter("Robin write to Sam and", pause: nil)
        check(near(more, 1300), "'and' at the end gives 600 ms more (\(more.map { Int($0) } ?? -1) ms)")
        let capped = await finalisedAfter("Robin write to Sam and", pause: 1700)
        check(near(capped, 2000), "never more than 2 s (\(capped.map { Int($0) } ?? -1) ms)")
    }

    /// A synthesizer without a sound. As the real one, it starts a moment after it was given something, ignores a stop
    /// before that, and a later stop cancels all it was given.
    private final class MuteSynth: AVSpeechSynthesizer, @unchecked Sendable {
        private var given: [AVSpeechUtterance] = []
        private(set) var saying: String?
        override func speak(_ u: AVSpeechUtterance) {
            given.append(u)
            if given.count == 1 { start() }
        }
        private func start() {
            nonisolated(unsafe) let me = self  // only ever used on the main queue
            DispatchQueue.main.async {
                guard let u = me.given.first else { return }
                me.saying = u.speechString
                me.delegate?.speechSynthesizer?(me, didStart: u)
            }
        }
        override func stopSpeaking(at boundary: AVSpeechBoundary) -> Bool {
            guard saying != nil else { return false }
            let all = given
            (given, saying) = ([], nil)
            for u in all { delegate?.speechSynthesizer?(self, didCancel: u) }
            return true
        }
        func finish() {
            let u = given.removeFirst()
            saying = nil
            delegate?.speechSynthesizer?(self, didFinish: u)
            if !given.isEmpty { start() }
        }
    }

    /// The voice hears of its synthesizer on the main queue, and robind over the socket.
    @MainActor private static func soon(_ what: String, _ holds: () -> Bool) async {
        for _ in 0..<250 where !holds() { try? await Task.sleep(for: .milliseconds(20)) }
        check(holds(), what)
    }

    @MainActor static func aClosedAnswerIsNotSaid() async {
        let w = await Wire(), synth = MuteSynth()
        let v = Voice(daemon: w.daemon, silent: false, synth: synth)
        v.speak(id: "an.l1", text: "One")
        await soon("an answer is said") { synth.saying == "One" }
        v.close("an.l1")
        check(synth.saying == nil, "Esc while it is said stops it")
        v.close("an.l2")
        v.speak(id: "an.l2", text: "Two")
        v.speak(id: "an.l3", text: "Three")
        await soon("Esc before its speech came keeps it unsaid, and the next answer is said") { synth.saying == "Three" }
        synth.finish()
        await soon("robind hears once of each") { w.spoke == ["an.l1 false", "an.l2 false", "an.l3 true"] }
        v.speak(id: "an.l4", text: "Four")
        v.close("an.l4")
        await soon("robind hears that it was not said") { w.spoke.last == "an.l4 false" }
        check(synth.saying == nil, "Esc just before its first sound stops it too")
        v.speak(id: "an.l5", text: "Five")
        v.speak(id: "jb.l5", text: "Job of five")
        await soon("an answer that starts a job is said") { synth.saying == "Five" }
        v.close(answer: "l5")
        v.close(answer: "l6")
        v.speak(id: "jb.l6", text: "Job of six")
        v.speak(id: "an.l7", text: "Seven")
        await soon("Esc on an answer keeps the news of its job unsaid, waiting or still to come") { synth.saying == "Seven" }
        check(w.spoke.contains("jb.l5 false"), "robind hears that the news was not said")
        // The rest of an answer, sent once the answer was whole, goes with the first sentence that went ahead of it.
        v.speak(id: "an.l8", text: "Eight, first sentence.")
        v.speak(id: "an.l8.2", text: "Eight, the rest.")
        v.close(answer: "l8")
        v.speak(id: "an.l8.3", text: "Eight, later still.")
        v.speak(id: "an.l9", text: "Nine")
        synth.finish()
        await soon("the next answer follows Seven without any part of Eight") {
            synth.saying == "Nine" && w.spoke.contains("an.l8.3 false")
        }
        check(w.spoke.contains("an.l8.2 false") && w.spoke.contains("an.l8.3 false"), "robind hears that the rest was not said")
        v.newDaemon()
        v.speak(id: "an.l1", text: "New")
        await soon("a new robind's first answer is said") { synth.saying == "New" }
    }

    @MainActor static func aNewSampleTakesThePlaceOfTheOld() async {
        let w = await Wire(), synth = MuteSynth()
        let v = Voice(daemon: w.daemon, silent: false, synth: synth)
        v.playSample("First voice")
        await soon("a sample is said") { synth.saying == "First voice" }
        v.playSample("Second voice")
        v.playSample("Third voice")
        await soon("the newest sample is said at once") { synth.saying == "Third voice" }
        v.speak(id: "an.l1", text: "One")
        synth.finish()
        await soon("and the answer after it") { synth.saying == "One" }
        v.playSample("Fourth voice")
        check(synth.saying == "One", "a sample does not cut off an answer")
        synth.finish()
        await soon("it comes after it") { synth.saying == "Fourth voice" }
    }

    @MainActor private static func order(_ n: Int, _ text: String = "Robin open Mail", final: Bool = true) -> [String: Any] {
        ["type": "transcript", "utterance": n, "text": text, "final": final]
    }

    /// robind runs but does not read, so what is sent piles up.
    @MainActor static func anOrderRobindCannotTakeIsReported() async {
        let w = await Wire()
        var told = 0
        w.daemon.onNotHeard = { told += 1 }
        w.reading = false
        let long = String(repeating: "x", count: 4000)
        for i in 0..<700 { w.daemon.send(["type": "voice", "t": i, "pad": long]) }
        w.daemon.send(order(1, "lovely weather"))
        w.daemon.send(order(2))
        await soon("the user is told that an order was not heard, once") { told == 1 }
        w.reading = true
        check(!w.daemon.takeLostCommand(), "and not a second time as a restart")
    }

    /// robind ends just after an order.
    @MainActor static func anOrderWithoutASignOfItIsLost() async {
        let w = await Wire()
        var came = 0, n = 0
        w.daemon.onMessage = { _ in came += 1 }
        let glance: [String: Any] = ["type": "capture_screen", "id": "a", "ax_only": true]
        for (what, text, answer, lost) in [("nothing", "Robin open Mail", nil, true), ("only its settings", "Robin open Mail", ["type": "settings_state"], true),
                                           ("only a glance at the window", "Robin open Mail", glance, true), ("its state", "Robin open Mail", ["type": "presence"], false),
                                           ("nothing, and it was not for Robin", "lovely weather", nil, false)] as [(String, String, [String: Any]?, Bool)] {
            n += 1
            w.daemon.send(order(n, text))
            await soon("robind has it") { w.transcripts.count == n }
            if let answer { let c = came; w.send(answer); await soon("the app has the answer") { came > c } }
            await w.restart()
            check(w.daemon.takeLostCommand() == lost, "robind sent \(what): the order is \(lost ? "" : "not ")lost")
        }
        w.daemon.send(order(9, final: false))
        await soon("robind has the first words") { w.transcripts.count == n + 1 }
        let c = came
        w.send(["type": "action"]); await soon("and acts on them") { came > c }
        w.daemon.send(order(9))
        await soon("then it gets the rest") { w.transcripts.count == n + 2 }
        await w.restart()
        check(!w.daemon.takeLostCommand(), "an order that ran before its last message is not lost")
    }

    @MainActor static func bannersWaitForRobind() async {
        var n: NotificationWatcher!
        let w = await Wire { d in
            n = NotificationWatcher(daemon: d)
            n.running = { [] }
            n.start()
            n.deliver([Banner(app: "Mail", title: "Slides", body: "Dana")])
        }
        check(w.banners == [], "robind was not there yet")
        n.deliver([Banner(app: "Mail", title: "Slides", body: "Dana"), Banner(app: "Mail", title: "Lunch", body: "Dana")])
        await soon("a banner read before robind was there reaches it later, once") { w.banners == ["Slides", "Lunch"] }
        n.stop()
    }

    @MainActor static func aCardButtonCanBePressedByVoiceOver() {
        let b = ChoiceButton(title: "Allow", primary: true, size: NSSize(width: 64, height: 28))
        var pressed = 0
        b.onClick = { pressed += 1 }
        check(b.isAccessibilityElement() && b.accessibilityRole() == .button && b.accessibilityLabel() == "Allow", "VoiceOver finds the button and its name")
        check(b.accessibilityPerformPress() && pressed == 1, "and can press it")
    }

    @MainActor static func otherSpeechIsSaidInFull() async {
        let w = await Wire(), synth = MuteSynth()
        let v = Voice(daemon: w.daemon, silent: false, synth: synth)
        for (id, text) in [("an.l1", "One"), ("an.l2", "Two"), ("an.l3", "Three"), ("an.l4", "Four")] { v.speak(id: id, text: text) }
        await soon("the first is said") { synth.saying == "One" }
        v.close("an.l1")
        await soon("Esc on the older answer goes on with the newer one") { synth.saying == "Two" }
        v.close("an.l3")
        check(synth.saying == "Two", "Esc on a waiting answer does not cut the one being said")
        synth.finish()
        await soon("nor is it said later") { synth.saying == "Four" }
        v.close("an.l2")
        check(synth.saying == "Four", "Esc on an answer that was said stops nothing")
        synth.finish()
        await soon("robind hears what was said") { w.spoke == ["an.l1 false", "an.l3 false", "an.l2 true", "an.l4 true"] }
    }

    @MainActor static func bannerOnScreenIsReportedOnce() {
        let w = NotificationWatcher(daemon: Daemon())
        let b = [Banner(app: "Calendar", title: "Standup", body: "")]
        var sent = 0
        for minute in 0...25 { sent += w.fresh(b, now: Double(minute) * 60_000).count }
        check(sent == 1, "a banner that stays on screen is new once")
        _ = w.fresh([], now: 25 * 60_000 + 2000)
        check(w.fresh(b, now: 36 * 60_000).count == 1, "the same banner 11 minutes after it went is new")
    }

    /// Previews hidden: a message every 5 minutes for 2 hours, each on screen for three polls, all with the same text.
    @MainActor static func repeatedBannersAreStillReported() {
        let w = NotificationWatcher(daemon: Daemon())
        let b = [Banner(app: "Messages", title: "Message", body: "")]
        var sent = 0
        for i in 0..<24 {
            for poll in 0..<4 { sent += w.fresh(poll < 3 ? b : [], now: Double(i) * 300_000 + Double(poll) * 2000).count }
        }
        check(sent == 12, "banners with the same text are reported again after 10 minutes (\(sent))")
    }

    // MARK: voice language

    /// English as it was: no `lang` in any transcript, so the messages are the same bytes.
    @MainActor static func englishTranscriptsCarryNoLanguage() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        hear(e, 0.2, at: nowMs())
        e.handle("Robin open Mail", final: true)
        await soon("a transcript of English reaches robind") { !w.transcripts.isEmpty }
        check(w.transcripts.allSatisfy { $0["lang"] == nil }, "English transcripts have no `lang`")
        e.running("en-GB")
        e.handle("Robin open Mail now", final: true)
        await soon("also in British English") { w.transcripts.count >= 2 }
        check(w.transcripts.allSatisfy { $0["lang"] == nil }, "nor does another English")
    }

    /// Another language says which it was heard in, partial and final, as the recogniser really ran.
    @MainActor static func aTranscriptSaysTheLanguageItWasHeardIn() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        e.running("de-DE")
        hear(e, 0.2, at: nowMs())
        e.handle("Robin, ja", final: true, from: "de-DE")
        await soon("the partial text is sent") { !w.transcripts.isEmpty }
        check(w.transcripts.allSatisfy { $0["lang"] as? String == "de-DE" }, "a German transcript says de-DE")
        await soon("and the final") { w.transcripts.contains { $0["final"] as? Bool == true } }
        check(w.transcripts.allSatisfy { $0["lang"] as? String == "de-DE" }, "the final too")
    }

    /// An older recogniser in another language that still reports after a new one began: its words are dropped, not labelled.
    @MainActor static func whatAnOlderRecogniserSaysIsNotSentUnderTheNewLanguage() async {
        let w = await Wire()
        let e = Ears(daemon: w.daemon, audioFile: nil)
        e.running("de-DE")
        hear(e, 0.2, at: nowMs())
        e.handle("Robin open Mail", final: true, from: "en-US")
        e.handle("Robin, ja", final: false, from: "fr-FR")
        e.running("")
        e.handle("Robin, ja", final: false, from: "de-DE")
        try? await Task.sleep(for: .milliseconds(300))
        check(w.transcripts.isEmpty, "results of another language, and of German while nothing runs, send nothing")
        e.running("en-US")
        e.handle("Robin open Mail", final: false, from: "en-GB")
        try? await Task.sleep(for: .milliseconds(100))
        check(w.transcripts.isEmpty, "a result in the previous English region is also dropped")
        e.handle("Robin open Mail", final: false, from: "en-US")
        await soon("the current English recogniser still reaches the daemon") { !w.transcripts.isEmpty }
        check(w.transcripts.allSatisfy { $0["lang"] == nil }, "without `lang`")
    }

    /// A text in a language with no voice on this Mac is shown, not read. A fixed English sentence keeps an English voice.
    @MainActor static func anAnswerInAnotherLanguageNeedsAVoiceOfIt() async {
        let w = await Wire(), synth = MuteSynth()
        nonisolated(unsafe) var asked: [String] = []
        let v = Voice(daemon: w.daemon, silent: false, synth: synth, voiceFor: { chosen, lang in
            asked.append(lang ?? "en")
            return lang == "ja-JP" ? nil : AVSpeechSynthesisVoice(language: "en-US")
        })
        v.speak(id: "an.l1", text: "画面に表の写真があります", lang: "ja-JP")
        await soon("robind hears that it was handled") { w.spoke == ["an.l1 true"] }
        check(synth.saying == nil, "no voice for Japanese: nothing is said")
        v.speak(id: "an.l2", text: "Auf dem Bildschirm ist eine Tabelle.", lang: "de-DE")
        await soon("a German answer with a voice is said") { synth.saying == "Auf dem Bildschirm ist eine Tabelle." }
        check(asked.contains("de-DE"), "with the German voice asked for")
        synth.finish()
        v.speak(id: "an.l3", text: "Hello", lang: nil)
        await soon("a fixed English sentence is said") { synth.saying == "Hello" }
        check(asked.last == "en", "with an English voice")
    }
}
