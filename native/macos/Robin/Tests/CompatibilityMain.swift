import AVFoundation
import Foundation
import Speech

extension AppTests {
    @MainActor static func compatibilityTests() async {
        await legacyPermissionCanBeCanceled()
        await legacyCaptureUsesOnlyTheCurrentFinal()
        await heldKeyTests()
        do {
            try legacyValues()
        } catch {
            check(false, "localized bundle fixture error code \((error as NSError).code)")
        }
    }

    @MainActor static func heldKeyTests() async {
        await heldKeyUsesTheCurrentSpeechContext()
        await modernHeldKeyJoinsOnlyItsOwnAudio()
        await legacyFinalsRespectSpeechBoundaries()
    }

    @MainActor private static func waitFor(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<200 {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return false
    }

    @MainActor private final class HeldKeys: GlobalKeys {
        var onPress: (BarKey, Double) -> Void = { _, _ in }
        var onRelease: (BarKey, Double) -> Void = { _, _ in }
        func set(_ key: Shortcut?, for slot: BarKey) -> Bool { true }
    }

    @MainActor private static func heldKeyUsesTheCurrentSpeechContext() async {
        let wire = await Wire()
        defer { wire.daemon.shutdown() }
        let fake = FakeRecognizer(locale: "fr-FR")
        var ready = false
        let ears = Ears(daemon: wire.daemon, audioFile: nil, usesLegacy: true, legacyRecognizerFor: { _ in fake },
                        injectedLegacyInput: { ready = true })
        ears.tongues = Tongues(all: ["fr": Tongue(code: "fr", locales: ["fr-FR"], englishName: "French",
            ownName: "Français", spaced: true, names: ["Robin"], sayYes: "", stop: [], no: [], wait: [],
            goOn: [], open: [], checked: true)])
        ears.listenIn("fr-FR")
        ears.enableLegacySpeech(true)
        ears.start()
        guard await waitFor({ ready }) else { return check(false, "held legacy recognizer is ready") }

        let keys = HeldKeys()
        let link = BarLink { wire.daemon.send($0) }
        link.onTalkKey = { ears.talkKey($0) }
        let shortcuts = BarShortcuts(keys: keys, link: link, open: {})
        guard shortcuts.apply(.talk, "ctrl+alt+d") == .on else { return check(false, "held key is registered") }
        let buffer = AVAudioPCMBuffer(
            pcmFormat: AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!, frameCapacity: 320)!
        buffer.frameLength = 320
        let audio = buffer.floatChannelData![0]
        func feed(_ level: Float, ending: Double) {
            audio.update(repeating: level, count: 320)
            ears.yield(buffer, captured: (ending - 20)...ending)
        }
        func drain() async -> Bool {
            let barrier = link.type("fixture barrier")
            return await waitFor { wire.typedIDs.contains(barrier) }
        }

        keys.onRelease(.talk, nowMs())
        let start = nowMs() - 2600
        keys.onPress(.talk, start)
        feed(0.2, ending: start - 5)
        check(fake.captures.isEmpty, "pre-press audio never reaches the held recognizer")
        feed(0.2, ending: start + 40)
        guard let first = fake.captures.last else { return check(false, "the physical key admits speech to Ears") }
        first.result("Ouvre", true, nil)
        for i in 1...6 { feed(0, ending: start + 40 + Double(i * 20)) }
        keys.onPress(.talk, start + 900)
        feed(0.2, ending: start + 2400)
        guard let next = fake.captures.last, next !== first else { return check(false, "a second fragment has its own local request") }
        next.result("le dossier", false, nil)
        let heldDrained = await drain()
        check(heldDrained && wire.speechFrames.isEmpty && wire.listenFrames.isEmpty && !next.ended,
              "quiet and repeating the key produce no speech, listen or endpoint frame")
        let released = nowMs() - 25
        keys.onRelease(.talk, released)
        keys.onRelease(.talk, released)
        feed(0.2, ending: released + 25)
        check(next.ended && next.frames == 320, "release ends capture before room speech")
        next.result("le dossier", true, nil)
        next.result("le dossier", true, nil)
        let sent = await drain()
        let frames = wire.speechFrames
        let held = frames.first
        let id = held?["utterance"] as? Int ?? 0
        let heard = held?["t_heard"] as? Double ?? 0
        check(sent && frames.count == 1 && Set(held?.keys.map { $0 } ?? []) ==
              ["type", "utterance", "text", "final", "lang", "t_speech_end", "t_heard"] &&
              held?["type"] as? String == "held_transcript" && held?["text"] as? String == "Ouvre le dossier" &&
              held?["lang"] as? String == "fr-FR" && held?["final"] as? Bool == true && id > 0 &&
              held?["t_speech_end"] as? Double == released && heard >= released && heard <= released + 3000,
              "release sends the entire original utterance and exact speech wire fields once")

        for change in ["approval", "focus", "pause", "review", "binding", "supersede", "echo", "timeout", "disconnect", "failure"] {
            let before = fake.captures.last
            let down = nowMs() - (change == "timeout" ? 3050 : 100)
            keys.onPress(.talk, down)
            feed(0.2, ending: down + 25)
            guard let stale = fake.captures.last, stale !== before else { return check(false, "cancellation case has a fresh capture") }
            let up = change == "timeout" ? down + 100 : nowMs()
            keys.onRelease(.talk, up)
            switch change {
            case "approval":
                let context = wire.daemon.speechContext
                wire.send(["type": "choice_card", "id": "fixture", "text": "Fixture"])
                let changed = await waitFor { wire.daemon.speechContext != context }
                check(changed, "approval changed on the socket")
            case "focus": link.focus(true)
            case "pause": ears.setPaused(true); ears.setPaused(false)
            case "review":
                let owner = UUID()
                check(ears.claimReviewMic(owner), "review claims the microphone")
                ears.releaseReviewMic(owner)
            case "binding": _ = shortcuts.apply(.talk, nil)
            case "supersede": keys.onPress(.talk, nowMs()); keys.onRelease(.talk, nowMs())
            case "echo": wire.daemon.setSpeaking(true); wire.daemon.setSpeaking(false)
            case "failure": stale.result("", false, .retry)
            case "disconnect": await wire.restart(); ears.daemonConnectionChanged()
            case "timeout":
                check(stale.ended, "release registered before its deadline")
                try? await Task.sleep(for: .milliseconds(100))
            default: break
            }
            stale.result("Ouvre le dossier", true, nil)
            if change == "binding" { _ = shortcuts.apply(.talk, "ctrl+alt+d") }
            let drained = await drain()
            check(drained && wire.speechFrames.count == 1 && wire.listenFrames.isEmpty,
                  "a changed \(change) boundary cannot submit an old hold")
            // Age the echo tail before the remaining cases, without adding room audio.
            if change == "echo" { try? await Task.sleep(for: .milliseconds(1550)) }
        }
        link.listen(true)
        let micDrained = await drain()
        check(micDrained && wire.listenFrames.count == 1 && wire.listenFrames.first?["on"] as? Bool == true,
              "the ordinary bar mic message still uses the listen window")
    }

    @MainActor private static func modernHeldKeyJoinsOnlyItsOwnAudio() async {
        guard #available(macOS 26, *), SpeechBackend.usesAnalyzer else { return }
        let wire = await Wire()
        defer { wire.daemon.shutdown() }
        let ears = Ears(daemon: wire.daemon, audioFile: nil)
        let analyzer = ears.installHeldAnalyzerFixture(locale: "en-US", finalize: { _ in true })
        let keys = HeldKeys()
        let link = BarLink { wire.daemon.send($0) }
        link.onTalkKey = { ears.talkKey($0) }
        let shortcuts = BarShortcuts(keys: keys, link: link, open: {})
        _ = shortcuts.apply(.talk, "ctrl+alt+d")

        let buffer = AVAudioPCMBuffer(
            pcmFormat: AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!, frameCapacity: 320)!
        buffer.frameLength = 320
        buffer.floatChannelData![0].initialize(repeating: 0.2, count: 320)
        let start = nowMs() - 2500
        ears.yield(buffer)
        keys.onPress(.talk, start)
        ears.handle("discarded", final: true, parts: [("discarded", 0, 0.02)], from: "en-US", recognizerID: analyzer)
        ears.yield(buffer, captured: (start + 10)...(start + 30))
        ears.handle("Find", final: true, parts: [("Find", 0.0201, 0.0399)], from: "en-US", recognizerID: analyzer)
        ears.yield(buffer, captured: (start + 2200)...(start + 2220))
        ears.handle("the window", final: false, parts: [("the window", 0.0401, 0.0599)], from: "en-US", recognizerID: analyzer)
        buffer.floatChannelData![0].update(repeating: 0, count: 320)
        for i in 1...5 {
            let end = start + 2220 + Double(i * 20)
            ears.yield(buffer, captured: (end - 20)...end)
        }
        let barrier = link.type("fixture barrier")
        let drained = await waitFor { wire.typedIDs.contains(barrier) }
        check(drained && wire.speechFrames.isEmpty && wire.listenFrames.isEmpty, "the analyzer keeps both fragments local")
        let released = nowMs()
        keys.onRelease(.talk, released)
        ears.yield(buffer, captured: (released + 1)...(released + 21))
        ears.handle("the window", final: true, parts: [("the window", 0.0401, 0.0599)], from: "en-US", recognizerID: analyzer)
        let delivered = await waitFor { wire.speechFrames.count == 1 }
        check(delivered && wire.speechFrames.first?["type"] as? String == "held_transcript" &&
              wire.speechFrames.first?["text"] as? String == "Find the window" &&
              wire.speechFrames.first?["t_speech_end"] as? Double == released,
              "the analyzer sends one completed release frame without pre-press or post-release speech")

        let ordinary = nowMs()
        ears.yield(buffer, captured: (ordinary - 20)...ordinary)
        ears.handle("ambient sample", final: false, parts: [("ambient sample", 0.1601, 0.1799)],
                    from: "en-US", recognizerID: analyzer)
        let ordinaryDelivered = await waitFor { wire.speechFrames.count == 2 }
        check(ordinaryDelivered && wire.speechFrames.last?["type"] as? String == "transcript" && wire.listenFrames.isEmpty,
              "post-release room speech uses the ordinary route")

        let next = nowMs() - 30
        keys.onPress(.talk, next)
        buffer.floatChannelData![0].update(repeating: 0.2, count: 320)
        ears.yield(buffer, captured: (next + 2)...(next + 22))
        ears.handle("old request", final: false, parts: [("old request", 0.1801, 0.1999)],
                    from: "en-US", recognizerID: analyzer)
        keys.onRelease(.talk, nowMs())
        check(ears.recogniserFailed(only: analyzer), "the active analyzer ended")
        ears.handle("old request", final: true, parts: [("old request", 0.1801, 0.1999)],
                    from: "en-US", recognizerID: analyzer)
        let afterFailure = link.type("fixture barrier")
        let failureDrained = await waitFor { wire.typedIDs.contains(afterFailure) }
        check(failureDrained && wire.speechFrames.count == 2, "a late result from the failed analyzer cannot submit")
    }

    @MainActor private static func legacyPermissionCanBeCanceled() async {
        var status = SFSpeechRecognizerAuthorizationStatus.notDetermined
        var replies: [@Sendable (SFSpeechRecognizerAuthorizationStatus) -> Void] = []
        var changes: [Bool] = []
        let permission = LegacySpeechPermission(currentStatus: { status }, request: { replies.append($0) })
        permission.changed = { changes.append($0) }
        check(replies.isEmpty && !permission.enabled, "launch reads status without requesting speech")
        permission.allow()
        permission.allow()
        permission.cancel()
        guard replies.count == 1 else { return check(false, "one outstanding OS request") }
        replies[0](.authorized)
        let canceled = await waitFor { !permission.waitingForSystem }
        check(canceled && changes.isEmpty && !permission.enabled, "cancel rejects an eventual grant")
        status = .authorized
        permission.allow()
        check(changes == [true] && permission.enabled, "explicit retry uses the grant")
    }

    private final class FakeCapture: LegacySpeechCapture {
        let result: @Sendable (String, Bool, LegacySpeechFailure?) -> Void
        var frames: AVAudioFrameCount = 0
        var ended = false
        var canceled = false

        init(result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) { self.result = result }
        func append(_ buffer: AVAudioPCMBuffer) { frames += buffer.frameLength }
        func finish() { ended = true }
        func cancel() { canceled = true }
    }

    private final class FakeRecognizer: LegacySpeechRecognizer {
        let locale: Locale
        init(locale: String = "en-US") { self.locale = Locale(identifier: locale) }
        var ready = true
        var captures: [FakeCapture] = []

        func capture(context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture {
            let next = FakeCapture(result: result)
            captures.append(next)
            return next
        }
    }

    @MainActor private static func legacyCaptureUsesOnlyTheCurrentFinal() async {
        let wire = await Wire()
        defer { wire.daemon.shutdown() }
        let fake = FakeRecognizer()
        var audioStarts = 0
        let ears = Ears(daemon: wire.daemon, audioFile: nil, usesLegacy: true, legacyRecognizerFor: { _ in fake },
                        injectedLegacyInput: { audioStarts += 1 })
        var blocked = false
        ears.onProblem = { blocked = $0 != nil }
        ears.start()
        let readyWithoutSpeech = await waitFor { blocked }
        let bar = BarLink { wire.daemon.send($0) }
        let before = bar.type("open Mail")
        let sentWithoutSpeech = await waitFor { wire.typedIDs.contains(before) }
        check(readyWithoutSpeech && sentWithoutSpeech && audioStarts == 0, "typed input reaches the daemon without speech access")
        await wire.restart()
        fake.ready = false
        ears.enableLegacySpeech(true)
        let missing = await waitFor { blocked }
        let afterRestart = bar.type("open Mail")
        let sentAfterRestart = await waitFor { wire.typedIDs.contains(afterRestart) }
        check(missing && sentAfterRestart && audioStarts == 0, "typed input survives restart and unavailable offline speech")
        fake.ready = true
        ears.enableLegacySpeech(true)
        let readyWithSpeech = await waitFor { audioStarts == 1 }
        guard readyWithSpeech,
              let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 320),
              let audio = buffer.floatChannelData?[0] else { return check(false, "legacy capture is ready") }

        buffer.frameLength = 320
        audio.initialize(repeating: 0.2, count: 320)
        func feed() {
            let time = nowMs()
            ears.hear(audio, count: 320, rate: 16_000, arrivalMs: time)
            ears.yield(buffer, captured: (time - 20)...time)
        }

        ears.talkKey(.press(nowMs() - 25))
        feed()
        guard let first = fake.captures.last else { return check(false, "voiced input opens a local request") }
        first.result("Robin open Mail", false, nil)
        check(first.frames == 320 && !first.ended, "hold-to-talk accepts a buffer without ending")
        ears.talkKey(.release(nowMs()))
        check(first.ended, "release asks the recognizer for its final")
        ears.setPaused(true)
        first.result("Robin open Mail", true, nil)
        ears.setPaused(false)
        try? await Task.sleep(for: .milliseconds(25))
        feed()
        guard let next = fake.captures.last, next !== first else { return check(false, "resume opens a fresh request") }
        first.result("Robin open Mail", true, nil)
        next.result("Robin open Mail", false, nil)
        check(first.canceled && wire.transcripts.isEmpty, "pause cancels the request and partials stay local")

        let context = wire.daemon.speechContext
        wire.send(["type": "choice_card", "id": "fixture", "text": "Fixture"])
        let cardArrived = await waitFor { wire.daemon.speechContext != context }
        check(cardArrived, "the actual wire advances the speech context when a card arrives")
        feed()
        next.result("yes", true, nil)
        ears.talkKey(.press(nowMs() - 25))
        feed()
        guard let current = fake.captures.last, current !== next else { return check(false, "new card opens a fresh request") }
        ears.talkKey(.release(nowMs()))
        current.result("Robin open Mail", true, nil)
        current.result("Robin open Mail", true, nil)

        let typed = bar.type("open Mail")
        let drained = await waitFor { wire.typedIDs.contains(typed) }
        let messages = wire.speechFrames
        check(drained && messages.count == 1 && messages.first?["final"] as? Bool == true &&
              messages.first?["type"] as? String == "held_transcript" && messages.first?["lang"] == nil && next.canceled, "one fresh final reaches the wire after cancellation and a card change")

        try? await Task.sleep(for: .milliseconds(25))
        feed()
        guard let failing = fake.captures.last, failing !== current else { return check(false, "a new local request opens") }
        failing.result("", false, .unavailable)
        let offline = await waitFor { blocked }
        let fallback = bar.type("open Mail")
        let typedAfterFailure = await waitFor { wire.typedIDs.contains(fallback) }
        check(offline && failing.canceled && typedAfterFailure, "an unavailable recognizer stops capture and leaves typing usable")
    }

    @MainActor private static func legacyFinalsRespectSpeechBoundaries() async {
        let wire = await Wire()
        defer { wire.daemon.shutdown() }
        let fake = FakeRecognizer()
        var ready = false
        let ears = Ears(daemon: wire.daemon, audioFile: nil, usesLegacy: true, legacyRecognizerFor: { _ in fake },
                        injectedLegacyInput: { ready = true })
        var retries = 0
        wire.daemon.onNotHeard = { retries += 1 }
        ears.enableLegacySpeech(true)
        ears.start()
        guard await waitFor({ ready }),
              let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 320),
              let audio = buffer.floatChannelData?[0] else { return check(false, "synthetic legacy input is ready") }
        buffer.frameLength = 320
        let bar = BarLink { wire.daemon.send($0) }
        func feed(_ level: Float, at time: Double = nowMs()) {
            audio.update(repeating: level, count: 320)
            ears.hear(audio, count: 320, rate: 16_000, arrivalMs: time)
            ears.yield(buffer, captured: (time - 20)...time)
        }
        func quiet(after time: Double) {
            for frame in 1...5 { feed(0, at: time + Double(frame) * 20) }
        }
        func drain() async -> Bool {
            let id = bar.type("wire barrier")
            return await waitFor { wire.typedIDs.contains(id) }
        }
        let phrase = "Robin open Mail"
        let normalEnd = nowMs()
        feed(0.2, at: normalEnd)
        guard let normal = fake.captures.last else { return check(false, "normal speech starts recognition") }
        normal.result(phrase, false, nil)
        try? await Task.sleep(for: .milliseconds(410))
        quiet(after: normalEnd)
        check(normal.ended, "normal silent buffers ask the recognizer to finalize")
        normal.result(phrase, true, nil)
        let normalDrained = await drain()
        check(normalDrained && wire.transcripts.count == 1 &&
              wire.transcripts.last?["t_speech_end"] as? Double == normalEnd, "normal silence sends the detected speech endpoint")

        let heldEnd = nowMs() - 200
        ears.talkKey(.press(heldEnd - 25))
        feed(0.2, at: heldEnd)
        guard let held = fake.captures.last, held !== normal else { return check(false, "held speech starts recognition") }
        held.result(phrase, true, nil)
        quiet(after: heldEnd)
        let heldDrained = await drain()
        check(heldDrained && wire.speechFrames.count == 1, "silence keeps an early final local while the key is held")
        let keyUp = nowMs()
        ears.talkKey(.release(keyUp))
        held.result(phrase, true, nil)
        let releasedDrained = await drain()
        check(releasedDrained && wire.speechFrames.count == 2 &&
              wire.speechFrames.last?["type"] as? String == "held_transcript" &&
              wire.speechFrames.last?["text"] as? String == phrase &&
              wire.speechFrames.last?["t_speech_end"] as? Double == keyUp, "release during silence sends the early final once")

        let beforeEarly = wire.transcripts.count
        try? await Task.sleep(for: .milliseconds(25))
        let earlyEnd = nowMs()
        feed(0.2, at: earlyEnd)
        guard let early = fake.captures.last, early !== held else { return check(false, "hands-free speech starts recognition") }
        early.result(phrase, true, nil)
        let earlyDrained = await drain()
        check(earlyDrained && wire.transcripts.count == beforeEarly, "a hands-free early final stays local before the quiet threshold")
        try? await Task.sleep(for: .milliseconds(410))
        quiet(after: earlyEnd)
        let earlyFinished = await drain()
        check(earlyFinished && wire.transcripts.count == beforeEarly + 1 &&
              wire.transcripts.last?["t_speech_end"] as? Double == earlyEnd, "quiet closes a hands-free early final at the audio endpoint")

        let beforeContinuation = wire.speechFrames.count
        ears.talkKey(.press(nowMs() - 25))
        feed(0.2)
        guard let interrupted = fake.captures.last, interrupted !== early else { return check(false, "continued speech starts a fresh request") }
        interrupted.result(phrase, true, nil)
        let continuedEnd = nowMs()
        feed(0.2, at: continuedEnd)
        quiet(after: continuedEnd)
        ears.talkKey(.release(nowMs()))
        let refused = await waitFor { retries == 1 }
        let interruptedDrained = await drain()
        check(refused && interruptedDrained && fake.captures.last === interrupted &&
              wire.speechFrames.count == beforeContinuation, "continued speech asks for a retry without sending the prefix or opening a second request")

        let transcriptCount = wire.speechFrames.count
        for boundary in ["card", "pause", "permission", "reconnect"] {
            let previous = fake.captures.last
            ears.talkKey(.press(nowMs() - 25))
            feed(0.2)
            guard let stale = fake.captures.last, stale !== previous else { return check(false, "boundary fixture starts recognition") }
            stale.result(phrase, true, nil)
            switch boundary {
            case "card":
                let context = wire.daemon.speechContext
                wire.send(["type": "choice_card", "id": "legacy-boundary", "text": "Fixture"])
                let changed = await waitFor { wire.daemon.speechContext != context }
                check(changed, "the card changes the live speech context")
            case "pause":
                ears.setPaused(true)
                ears.setPaused(false)
            case "permission":
                fake.ready = false
            default:
                await wire.restart()
                ears.daemonConnectionChanged()
            }
            ears.talkKey(.release(nowMs()))
            stale.result(phrase, true, nil)
            feed(0)
            fake.ready = true
            let drained = await drain()
            check(drained && wire.speechFrames.count == transcriptCount, "the \(boundary) boundary rejects an early final and its duplicate")
        }

        let beforeOrdinary = fake.captures.last
        ears.talkKey(.press(nowMs() - 25))
        feed(0)
        ears.talkKey(.release(nowMs()))
        try? await Task.sleep(for: .milliseconds(25))
        let start = nowMs()
        feed(0.2, at: start)
        guard let ordinary = fake.captures.last, ordinary !== beforeOrdinary else {
            return check(false, "ordinary speech starts after a silent hold")
        }
        ordinary.result(phrase, false, nil)
        feed(0.2, at: start + 20)
        check(!ordinary.ended && ordinary.frames == 640, "a silent hold leaves the next ordinary speech buffers open")
        ears.talkKey(.release(nowMs()))
        let ordinaryEnd = start + 40
        feed(0.2, at: ordinaryEnd)
        check(!ordinary.ended && ordinary.frames == 960, "a duplicate key-up leaves the ordinary turn open")
        try? await Task.sleep(for: .milliseconds(450))
        quiet(after: ordinaryEnd)
        ordinary.result(phrase, true, nil)
        let ordinaryDrained = await drain()
        check(ordinaryDrained && wire.speechFrames.count == transcriptCount + 1 &&
              wire.transcripts.last?["final"] as? Bool == true &&
              wire.transcripts.last?["text"] as? String == phrase &&
              wire.transcripts.last?["t_speech_end"] as? Double == ordinaryEnd, "ordinary speech reaches the daemon only at its own endpoint")

        let beforeResume = wire.transcripts.count
        let beforeRetry = retries
        let waitingEnd = nowMs()
        feed(0.2, at: waitingEnd)
        guard let waiting = fake.captures.last, waiting !== ordinary else { return check(false, "a new turn starts before speech resumes") }
        waiting.result(phrase, false, nil)
        try? await Task.sleep(for: .milliseconds(410))
        quiet(after: waitingEnd)
        check(waiting.ended, "the engine requests a final before the speaker resumes")
        let newerEnd = nowMs()
        feed(0.2, at: newerEnd)
        waiting.result(phrase, true, nil)
        waiting.result(phrase, true, nil)
        let staleDrained = await drain()
        check(staleDrained && waiting.canceled && wire.transcripts.count == beforeResume &&
              retries == beforeRetry, "new loud audio retires the pending final and its duplicate before any command or retry")
        try? await Task.sleep(for: .milliseconds(2_050))
        quiet(after: newerEnd)
        let retryDrained = await drain()
        check(retryDrained && retries == beforeRetry + 1 && fake.captures.last === waiting &&
              wire.transcripts.count == beforeResume, "the resumed stretch asks once for a retry without sending a command")

        let recoveryEnd = nowMs()
        feed(0.2, at: recoveryEnd)
        guard let recovery = fake.captures.last, recovery !== waiting else { return check(false, "the retry starts a fresh request") }
        recovery.result(phrase, false, nil)
        try? await Task.sleep(for: .milliseconds(410))
        quiet(after: recoveryEnd)
        recovery.result(phrase, false, nil)
        feed(0, at: recoveryEnd + 120)
        waiting.result(phrase, true, nil)
        recovery.result(phrase, true, nil)
        recovery.result(phrase, true, nil)
        let recoveryDrained = await drain()
        check(recoveryDrained && recovery.ended && !recovery.canceled && wire.transcripts.count == beforeResume + 1 &&
              wire.transcripts.last?["final"] as? Bool == true &&
              wire.transcripts.last?["text"] as? String == phrase &&
              wire.transcripts.last?["t_speech_end"] as? Double == recoveryEnd && retries == beforeRetry + 1,
              "extra quiet and a trailing callback allow one legitimate recovery final at its audio endpoint")
    }

    private static func legacyValues() throws {
        let valid = Data([0xEF, 0xBB, 0xBF, 0x00, 0xEF, 0xBF, 0xBD, 0xC3, 0xA9])
        check(SettingsFile.legacyUTF8(valid)?.utf8.elementsEqual(valid) == true, "legacy UTF-8 preserves every valid byte")
        for malformed: [UInt8] in [[0xC0, 0x80], [0xED, 0xA0, 0x80], [0xF0, 0x9F], [0x80], [0xF4, 0x90, 0x80, 0x80]] {
            check(SettingsFile.legacyUTF8(Data(malformed)) == nil, "legacy UTF-8 rejects an invalid sequence")
        }

        let root = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).app")
        defer { try? FileManager.default.removeItem(at: root) }
        let contents = root.appendingPathComponent("Contents")
        let resources = contents.appendingPathComponent("Resources")
        for (language, value) in [("en", "Fixture"), ("fr", "Application") ] {
            let directory = resources.appendingPathComponent("\(language).lproj")
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try "\"CFBundleDisplayName\" = \"\(value)\";".write(to: directory.appendingPathComponent("InfoPlist.strings"), atomically: true, encoding: .utf8)
        }
        let info = ["CFBundleIdentifier": "invalid.robin.fixture", "CFBundleName": "FixtureName", "CFBundleDevelopmentRegion": "en",
                    "CFBundlePackageType": "APPL"]
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: contents.appendingPathComponent("Info.plist"))
        guard let bundle = Bundle(url: root) else { return check(false, "fixture bundle opens") }
        let keys = ["CFBundleDisplayName", "CFBundleName", "Missing"]
        let names = AppNames.localizedNames(in: bundle, keys: keys, preferences: ["fr-CA", "en"], useLegacyLookup: true)
        check(names == ["Application", "FixtureName"], "localized names use the app's preferred language and retain raw fallback")
    }
}
