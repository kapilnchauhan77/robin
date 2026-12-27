import AVFoundation
import Foundation
import Speech

extension AppTests {
    @MainActor static func compatibilityTests() async {
        await legacyPermissionCanBeCanceled()
        await legacyCaptureUsesOnlyTheCurrentFinal()
        await legacyFinalsRespectSpeechBoundaries()
        do {
            try legacyValues()
        } catch {
            check(false, "localized bundle fixture error code \((error as NSError).code)")
        }
    }

    @MainActor private static func waitFor(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<200 {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return false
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
        let locale = Locale(identifier: "en-US")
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
            ears.hear(audio, count: 320, rate: 16_000, arrivalMs: nowMs())
            ears.yield(buffer)
        }

        ears.talkKey(down: true)
        feed()
        guard let first = fake.captures.last else { return check(false, "voiced input opens a local request") }
        first.result("Robin open Mail", false, nil)
        check(first.frames == 320 && !first.ended, "hold-to-talk accepts a buffer without ending")
        ears.talkKey(down: false)
        check(first.ended, "release asks the recognizer for its final")
        ears.setPaused(true)
        first.result("Robin open Mail", true, nil)
        ears.setPaused(false)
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
        ears.talkKey(down: true)
        feed()
        guard let current = fake.captures.last, current !== next else { return check(false, "new card opens a fresh request") }
        ears.talkKey(down: false)
        current.result("Robin open Mail", true, nil)
        current.result("Robin open Mail", true, nil)

        let typed = bar.type("open Mail")
        let drained = await waitFor { wire.typedIDs.contains(typed) }
        let messages = wire.transcripts
        check(drained && messages.count == 1 && messages.first?["final"] as? Bool == true &&
              messages.first?["lang"] == nil && next.canceled, "one fresh final reaches the wire after cancellation and a card change")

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
            ears.yield(buffer)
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

        let heldEnd = nowMs()
        ears.talkKey(down: true)
        feed(0.2, at: heldEnd)
        guard let held = fake.captures.last, held !== normal else { return check(false, "held speech starts recognition") }
        held.result(phrase, true, nil)
        quiet(after: heldEnd)
        let heldDrained = await drain()
        check(heldDrained && wire.transcripts.count == 1, "silence keeps an early final local while the key is held")
        ears.talkKey(down: false)
        held.result(phrase, true, nil)
        let releasedDrained = await drain()
        check(releasedDrained && wire.transcripts.count == 2 &&
              wire.transcripts.last?["text"] as? String == phrase &&
              wire.transcripts.last?["t_speech_end"] as? Double == heldEnd, "release during silence sends the early final once")

        let beforeEarly = wire.transcripts.count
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

        let beforeContinuation = wire.transcripts.count
        ears.talkKey(down: true)
        feed(0.2)
        guard let interrupted = fake.captures.last, interrupted !== early else { return check(false, "continued speech starts a fresh request") }
        interrupted.result(phrase, true, nil)
        let continuedEnd = nowMs()
        feed(0.2, at: continuedEnd)
        quiet(after: continuedEnd)
        ears.talkKey(down: false)
        let refused = await waitFor { retries == 1 }
        let interruptedDrained = await drain()
        check(refused && interruptedDrained && fake.captures.last === interrupted &&
              wire.transcripts.count == beforeContinuation, "continued speech asks for a retry without sending the prefix or opening a second request")

        let transcriptCount = wire.transcripts.count
        for boundary in ["card", "pause", "permission", "reconnect"] {
            let previous = fake.captures.last
            ears.talkKey(down: true)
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
            ears.talkKey(down: false)
            stale.result(phrase, true, nil)
            feed(0)
            fake.ready = true
            let drained = await drain()
            check(drained && wire.transcripts.count == transcriptCount, "the \(boundary) boundary rejects an early final and its duplicate")
        }

        let beforeOrdinary = fake.captures.last
        ears.talkKey(down: true)
        feed(0)
        ears.talkKey(down: false)
        let start = nowMs()
        feed(0.2, at: start)
        guard let ordinary = fake.captures.last, ordinary !== beforeOrdinary else {
            return check(false, "ordinary speech starts after a silent hold")
        }
        ordinary.result(phrase, false, nil)
        feed(0.2, at: start + 20)
        check(!ordinary.ended && ordinary.frames == 640, "a silent hold leaves the next ordinary speech buffers open")
        ears.talkKey(down: false)
        let ordinaryEnd = start + 40
        feed(0.2, at: ordinaryEnd)
        check(!ordinary.ended && ordinary.frames == 960, "a duplicate key-up leaves the ordinary turn open")
        try? await Task.sleep(for: .milliseconds(450))
        quiet(after: ordinaryEnd)
        ordinary.result(phrase, true, nil)
        let ordinaryDrained = await drain()
        check(ordinaryDrained && wire.transcripts.count == transcriptCount + 1 &&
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
