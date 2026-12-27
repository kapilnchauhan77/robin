import AVFoundation
import Foundation

@main
struct ReviewDictationTests {
    @MainActor static func main() async {
        do {
            try await run()
        } catch {
            print("FAIL: \((error as? Failure)?.check ?? "unexpected test error")")
            exit(1)
        }
    }

    @MainActor private static func run() async throws {
        if #available(macOS 26.0, *) { try await recorderLifecycle() }
        let tongues = Tongues.load(at: URL(fileURLWithPath: CommandLine.arguments[1]))
        let choices = ReviewDictation.choices(tongues)
        try require(Set(choices.map(\.locale)) == [
            "hi-IN", "es-ES", "fr-FR", "de-DE", "it-IT", "pt-BR", "ja-JP", "ko-KR", "zh-CN"
        ], "locale list")
        try require(!ReviewDictation.hasLocale("es-ES", in: ["es-MX", "en-US"]), "no locale fallback")
        try require(ReviewDictation.hasLocale("zh-CN", in: ["zh_CN"]), "canonical identifier")

        let draft = try unwrap(ReviewDictationDraft("yes\nsend🙂"))
        try require(draft.submission(in: draft.suffix, pasted: []) == nil, "dictation alone")
        try require(draft.submission(in: "yes send🙂", pasted: []) == nil, "missing protected suffix")
        try require(draft.submission(in: "Read" + draft.suffix, pasted: [0..<4]) == nil, "pasted instruction")
        try require(draft.permitsEdit(in: "Read" + draft.suffix, range: NSRange(location: 0, length: 4)), "instruction edit")
        try require(!draft.permitsEdit(in: "Read" + draft.suffix, range: NSRange(location: 4, length: 1)), "protected text edit")
        try require(draft.submission(in: String(repeating: "a", count: 3999) + draft.suffix, pasted: []) == nil, "wire limit")
        let result = try unwrap(draft.submission(in: "Read" + draft.suffix, pasted: []))
        try require(result.text == "Read yes send🙂" && result.pasted == [4..<14], "scalar trust range")

        try require(ReviewDictation.hasLocale("zh-CN", in: ["zh-Hans-CN"]), "installed canonical script")
        try require(!ReviewDictation.hasLocale("zh-CN", in: ["zh-Hant-CN", "zh-Hans", "zh-Hans-SG"]),
                    "no script or region fallback")

        let recorder = FakeRecorder()
        let listening = FakeListening()
        let session = ReviewDictation(testMode: false, listening: listening, makeRecorder: { recorder })
        session.canRecord = { true }

        session.start(choices[0], foreground: false, paused: false)
        try require(recorder.checks == 0, "background")
        session.start(choices[0], foreground: true, paused: true)
        try require(recorder.checks == 0, "user pause")
        let fixture = ReviewDictation(testMode: true, listening: listening, makeRecorder: { recorder })
        fixture.start(choices[0], foreground: true, paused: false)
        try require(recorder.checks == 0, "test mode")

        recorder.unavailable = .languageMissing
        await session.start(choices[0], foreground: true, paused: false)?.value
        try require(session.state == .unavailable(.languageMissing) && recorder.starts == 0, "missing pack")
        recorder.unavailable = .microphone
        await session.start(choices[0], foreground: true, paused: false)?.value
        try require(session.state == .unavailable(.microphone) && recorder.starts == 0, "microphone unavailable")
        recorder.unavailable = nil
        recorder.returnImmediately = true
        await session.start(choices[0], foreground: true, paused: false)?.value
        try require(session.state == .unavailable(.listeningBusy) && recorder.starts == 0 && listening.owner == nil,
                    "busy engine releases the claim without recording")
        let releasesBeforeCapture = listening.releases
        recorder.returnImmediately = false
        listening.response = true
        let first = try unwrap(session.start(choices[0], foreground: true, paused: false))
        await recorder.whenStarted()
        try require(session.state == .recording && listening.releases - releasesBeforeCapture == 0, "capture has exclusive access")
        try require(session.start(choices[1], foreground: true, paused: false) == nil, "parallel start")
        session.stop()
        await first.value
        try require(session.state == .review("yes") && listening.releases - releasesBeforeCapture == 0, "stop holds the pause through review")
        session.focusLost()
        session.userPaused()
        try require(session.state == .review("yes") && listening.releases - releasesBeforeCapture == 0, "review keeps the pause")
        session.cancel()
        try require(session.state == .ready && listening.releases - releasesBeforeCapture == 1, "close releases")

        let cancels = recorder.cancels
        let second = try unwrap(session.start(choices[0], foreground: true, paused: false))
        await recorder.whenStarted()
        session.focusLost()
        await second.value
        try require(session.state == .ready && listening.releases - releasesBeforeCapture == 2 && recorder.cancels == cancels + 1, "focus loss drops late result")

        let checks = recorder.checks
        let starting = try unwrap(session.start(choices[0], foreground: true, paused: false))
        session.cancel()
        await starting.value
        try require(session.state == .ready && recorder.checks == checks && listening.releases - releasesBeforeCapture == 2, "close before preparation")
        try await interruptedAcknowledgments(choices[0])
        try await ordinaryListener(choices[0])
        try await reviewInterruptsLegacyFinal(choices[0])
        print("Review dictation checks passed")
    }

    @available(macOS 26.0, *)
    @MainActor private static func recorderLifecycle() async throws {
        let cancelled = ReviewDictationRecorder()
        let cancelledAnalysis = FakeAnalysis()
        do {
            _ = try await cancelled.record(didStart: { cancelled.stop() }, makeAnalysis: {
                cancelledAnalysis.make(beforeResult: {
                    cancelled.cancel()
                    cancelled.stop()
                    cancelled.cancel()
                })
            })
            throw Failure(check: "direct cancel returned a transcript")
        } catch is CancellationError {}
        try require(cancelledAnalysis.cancels == 1, "direct cancel finishes its analyzer once")

        let starting = ReviewDictationRecorder()
        let startingAnalysis = FakeAnalysis()
        var didStart = false
        do {
            _ = try await starting.record(didStart: { didStart = true }, makeAnalysis: {
                startingAnalysis.make(start: {
                    do {
                        _ = try await starting.record(didStart: {}, makeAnalysis: {
                            throw Failure(check: "an overlapping run tried to create an analyzer")
                        })
                        throw Failure(check: "an overlapping run was accepted")
                    } catch ReviewDictation.Issue.failed {}
                    starting.cancel()
                })
            })
            throw Failure(check: "cancelled preparation returned text")
        } catch is CancellationError {}
        try require(!didStart && startingAnalysis.cancels == 1, "cancelled preparation never announces capture")

        let failed = ReviewDictationRecorder()
        let failedAnalysis = FakeAnalysis()
        do {
            _ = try await failed.record(didStart: { failed.stop() }, makeAnalysis: {
                failedAnalysis.make(fails: true)
            })
            throw Failure(check: "analysis failure returned text")
        } catch ReviewDictation.Issue.microphone {}
        try require(failedAnalysis.cancels == 1, "analysis failure finishes its analyzer once")
        do {
            _ = try await failed.record(didStart: {}, makeAnalysis: {
                throw Failure(check: "a spent recorder tried to create another analyzer")
            })
            throw Failure(check: "a spent recorder accepted another run")
        } catch ReviewDictation.Issue.failed {}

        let retry = ReviewDictationRecorder()
        let retryAnalysis = FakeAnalysis()
        let text = try await retry.record(didStart: {
            failed.cancel()
            retry.stop()
            retry.stop()
        }, makeAnalysis: { retryAnalysis.make() })
        try require(text == "sample" && retryAnalysis.cancels == 0, "stop returns the fresh analyzer's transcript")
        try require(failedAnalysis.cancels == 1, "late cancellation does not finish an analyzer again")
    }

    @MainActor private static func interruptedAcknowledgments(_ language: ReviewDictation.Language) async throws {
        let listening = FakeListening()
        listening.response = nil
        let recorder = FakeRecorder()
        recorder.returnImmediately = true
        let session = ReviewDictation(testMode: false, listening: listening, makeRecorder: { recorder })
        var canRecord = true
        session.canRecord = { canRecord }

        let canceled = try unwrap(session.start(language, foreground: true, paused: false))
        let old = await listening.whenWaiting()
        try require(session.state == .starting && recorder.starts == 0, "recording waits for the queue")
        session.stop()
        try require(session.state == .ready && listening.owner == nil, "stop while waiting releases immediately")

        let restart = try unwrap(session.start(language, foreground: true, paused: false))
        let current = await listening.whenWaiting()
        listening.acknowledge(old)
        await canceled.value
        try require(listening.owner == current && recorder.starts == 0, "stale acknowledgement cannot affect the new claim")
        canRecord = false
        listening.acknowledge(current)
        await restart.value
        try require(session.state == .unavailable(.listeningBusy) && listening.owner == nil && recorder.starts == 0,
                    "pending approval prevents capture after the wait")

        canRecord = true
        let disconnected = try unwrap(session.start(language, foreground: true, paused: false))
        let pending = await listening.whenWaiting()
        session.connectionLost()
        listening.acknowledge(pending)
        await disconnected.value
        try require(session.state == .ready && listening.owner == nil && recorder.starts == 0,
                    "disconnect invalidates an outstanding acknowledgement")
    }

    @MainActor private static func ordinaryListener(_ language: ReviewDictation.Language) async throws {
        // Exercise production claim, queue acknowledgement and release without calling Ears.start().
        let ears = Ears(daemon: Daemon(), audioFile: nil)
        let recorder = FakeRecorder()
        let session = ReviewDictation(testMode: false, listening: ears, makeRecorder: { recorder })
        session.canRecord = { true }

        ears.setPaused(true)
        await session.start(language, foreground: true, paused: false)?.value
        try require(ears.isPaused && recorder.starts == 0, "cannot borrow an existing pause")
        ears.setPaused(false)

        let recording = try unwrap(session.start(language, foreground: true, paused: false))
        await recorder.whenStarted()
        try require(ears.isPaused, "the real queue acknowledges an uninitialized engine only while paused")
        session.stop()
        await recording.value
        ears.setPaused(true)
        ears.setPaused(false)
        session.connectionLost()
        try require(ears.isPaused && session.state == .review("yes"), "resume and disconnect preserve unsent review")
        session.cancel()
        try require(!ears.isPaused, "closing restores enabled listening")

        let delayed = FakeListening(ears: ears)
        delayed.response = nil
        let waitingSession = ReviewDictation(testMode: false, listening: delayed, makeRecorder: { recorder })
        waitingSession.canRecord = { true }
        let next = try unwrap(waitingSession.start(language, foreground: true, paused: false))
        let pending = await delayed.whenWaiting()
        ears.setPaused(true)
        waitingSession.userPaused()
        try require(ears.isPaused && waitingSession.state == .unavailable(.paused), "user pause survives cancellation while waiting")
        ears.setPaused(false)
        delayed.acknowledge(pending)
        await next.value
        try require(!ears.isPaused && recorder.starts == 1, "resuming does not revive the canceled recording")

        let revoked = try unwrap(session.start(language, foreground: true, paused: false))
        await recorder.whenStarted()
        recorder.fail(.microphone)
        await revoked.value
        try require(session.state == .unavailable(.microphone) && !ears.isPaused, "permission loss releases without producing a review")
    }

    struct Failure: Error { let check: String }

    @MainActor private static func reviewInterruptsLegacyFinal(_ language: ReviewDictation.Language) async throws {
        // The executable runs in a temporary directory; the daemon connects only to this local socket.
        try require(ProcessInfo.processInfo.environment["ROBIN_SOCKET"] == "fixture.sock", "isolated legacy fixture path")
        let server = socket(AF_UNIX, SOCK_STREAM, 0)
        try require(server >= 0, "legacy fixture socket")
        defer { close(server) }
        var address = sockaddr_un()
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) {
            $0.copyBytes(from: "fixture.sock".utf8CString.map { UInt8(bitPattern: $0) })
        }
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(server, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        try require(bound == 0, "legacy fixture binds")
        defer { unlink("fixture.sock") }
        try require(listen(server, 1) == 0, "legacy fixture listens")

        let daemon = Daemon()
        daemon.start(spawn: false)
        defer { daemon.shutdown() }
        let recognizer = ReviewLegacyRecognizer()
        var ready = false
        let sent = ReviewSpeechFrames()
        daemon.onTranscriptSent = { sent.append($0) }
        let ears = Ears(daemon: daemon, audioFile: nil, usesLegacy: true, legacyRecognizerFor: { _ in recognizer },
                        injectedLegacyInput: { ready = true })
        ears.enableLegacySpeech(true)
        ears.start()
        let recorder = FakeRecorder()
        let review = ReviewDictation(testMode: false, listening: ears, makeRecorder: { recorder })
        review.canRecord = { true }
        defer { review.cancel() }

        func waitFor(_ condition: () -> Bool) async -> Bool {
            let deadline = ContinuousClock.now + .seconds(3)
            while !condition() && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(10))
            }
            return condition()
        }
        try require(await waitFor { ready && daemon.connected }, "legacy fixture ready")
        let format = try unwrap(AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1))
        let buffer = try unwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 320))
        buffer.frameLength = 320
        let samples = try unwrap(buffer.floatChannelData?[0])
        samples.initialize(repeating: 0.2, count: 320)
        func feed() {
            let time = nowMs()
            ears.hear(samples, count: 320, rate: 16_000, arrivalMs: time)
            ears.yield(buffer, captured: (time - 20)...time)
        }

        ears.talkKey(.press(nowMs() - 25))
        feed()
        let interrupted = try unwrap(recognizer.captures.last)
        ears.talkKey(.release(nowMs()))
        try require(interrupted.finished && interrupted.frames == 320, "held turn awaits its final")

        let recording = try unwrap(review.start(language, foreground: true, paused: false))
        try require(await waitFor { review.state == .recording }, "review takes the microphone")
        interrupted.final("discard this sample")
        feed()
        review.stop()
        await recording.value
        feed()
        try require(review.state == .review("yes") && recognizer.captures.count == 1 && interrupted.frames == 320,
                    "recording and review keep new input away from ordinary speech")

        ears.setPaused(true)
        review.cancel()
        feed()
        try require(ears.isPaused && recognizer.captures.count == 1, "closing review respects a later user pause")
        ears.setPaused(false)
        interrupted.final("discard this sample")
        try require(sent.texts.isEmpty && interrupted.cancelled, "review cancels the pending held final across resume")

        ears.talkKey(.press(nowMs() - 25))
        feed()
        let fresh = try unwrap(recognizer.captures.last)
        try require(fresh !== interrupted && fresh.frames == 320, "resuming opens a fresh held turn")
        ears.talkKey(.release(nowMs()))
        interrupted.final("discard this sample")
        fresh.final("fresh sample")
        try require(await waitFor { sent.texts == ["fresh sample"] }, "only the fresh final reaches the daemon send path")
    }

    static func require(_ condition: Bool, _ check: String) throws {
        if !condition { throw Failure(check: check) }
    }

    static func unwrap<T>(_ value: T?) throws -> T {
        guard let value else { throw Failure(check: "expected a result") }
        return value
    }
}

private final class ReviewSpeechFrames: @unchecked Sendable {
    private let lock = NSLock()
    private var values: [String] = []
    var texts: [String] { lock.withLock { values } }
    func append(_ text: String) { lock.withLock { values.append(text) } }
}

private final class ReviewLegacyRecognizer: LegacySpeechRecognizer {
    let locale = Locale(identifier: "en-US")
    let ready = true
    private(set) var captures: [ReviewLegacyCapture] = []

    func capture(context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture {
        let capture = ReviewLegacyCapture(result: result)
        captures.append(capture)
        return capture
    }
}

private final class ReviewLegacyCapture: LegacySpeechCapture {
    private let result: @Sendable (String, Bool, LegacySpeechFailure?) -> Void
    private(set) var frames: AVAudioFrameCount = 0
    private(set) var finished = false
    private(set) var cancelled = false

    init(result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) { self.result = result }
    func append(_ buffer: AVAudioPCMBuffer) { frames += buffer.frameLength }
    func finish() { finished = true }
    func cancel() { cancelled = true }
    func final(_ text: String) { result(text, true, nil) }
}

@available(macOS 26.0, *)
@MainActor
private final class FakeAnalysis {
    private(set) var cancels = 0

    func make(
        fails: Bool = false,
        start: @MainActor @escaping () async throws -> Void = {},
        beforeResult: @MainActor @Sendable @escaping () -> Void = {}
    ) -> ReviewDictationRecorder.Analysis {
        .init(start: start, finalize: {
            if fails { throw ReviewDictation.Issue.microphone }
        }, transcript: {
            await beforeResult()
            return "sample"
        }, cancel: { await self.countCancellation() })
    }

    private func countCancellation() { cancels += 1 }
}

@MainActor
private final class FakeRecorder: ReviewDictationRecording {
    var unavailable: ReviewDictation.Issue?
    var returnImmediately = false
    private(set) var checks = 0
    private(set) var starts = 0
    private(set) var cancels = 0
    private var result: CheckedContinuation<String, any Error>?
    private var started: CheckedContinuation<Void, Never>?

    func check(locale: String) async throws {
        checks += 1
        if let unavailable { throw unavailable }
    }

    func record(didStart: () -> Void) async throws -> String {
        starts += 1
        didStart()
        if returnImmediately { return "yes" }
        return try await withCheckedThrowingContinuation {
            result = $0
            started?.resume()
            started = nil
        }
    }

    func whenStarted() async {
        if result != nil { return }
        await withCheckedContinuation { started = $0 }
    }

    func fail(_ issue: ReviewDictation.Issue) { result?.resume(throwing: issue); result = nil }
    func stop() { result?.resume(returning: "yes"); result = nil }
    func cancel() { cancels += 1; stop() }
}


@MainActor
private final class FakeListening: ReviewDictationListening {
    var response: Bool? = false
    private(set) var owner: UUID?
    private(set) var releases = 0
    private var pending: [UUID: CheckedContinuation<Bool, Never>] = [:]
    private var waiting: CheckedContinuation<UUID, Never>?
    private let ears: Ears?

    init(ears: Ears? = nil) { self.ears = ears }

    func claimReviewMic(_ id: UUID) -> Bool {
        guard owner == nil, ears?.claimReviewMic(id) != false else { return false }
        owner = id
        return true
    }

    func reviewMicIsPaused(_ id: UUID) async -> Bool {
        if let response { return response }
        let acknowledged = await withCheckedContinuation {
            pending[id] = $0
            waiting?.resume(returning: id)
            waiting = nil
        }
        if let ears, acknowledged { return await ears.reviewMicIsPaused(id) }
        return acknowledged
    }

    func releaseReviewMic(_ id: UUID) {
        guard owner == id else { return }
        owner = nil
        ears?.releaseReviewMic(id)
        releases += 1
    }

    func whenWaiting() async -> UUID {
        if let owner, pending[owner] != nil { return owner }
        return await withCheckedContinuation { waiting = $0 }
    }

    func acknowledge(_ id: UUID) { pending.removeValue(forKey: id)?.resume(returning: true) }
}
