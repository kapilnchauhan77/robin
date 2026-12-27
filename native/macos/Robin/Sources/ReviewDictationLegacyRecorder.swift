import AVFoundation
import Foundation
import Speech

@MainActor
final class ReviewDictationLegacyRecorder: ReviewDictationRecording {
    struct Input {
        let isRunning: () -> Bool
        let stop: () -> Void
    }

    private let microphoneAuthorized: () -> Bool
    private let speechAuthorized: () -> Bool
    private let recognizerFor: (String) -> (any LegacySpeechRecognizer)?
    private let startInput: @MainActor (@escaping AVAudioNodeTapBlock, @escaping @Sendable () -> Void) throws -> Input
    private let finalWait: Duration
    private let clock = ContinuousClock()

    private enum State { case ready, recording, stopping, ended }
    private var state = State.ready
    private var recognizer: (any LegacySpeechRecognizer)?
    private var capture: (any LegacySpeechCapture)?
    private var audio: AudioFeed?
    private var input: Input?
    private var events: Events?
    private var watch: Task<Void, Never>?

    init(
        microphoneAuthorized: @escaping () -> Bool = {
            AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
        },
        speechAuthorized: @escaping () -> Bool = { SFSpeechRecognizer.authorizationStatus() == .authorized },
        recognizerFor: @escaping (String) -> (any LegacySpeechRecognizer)? = AppleLegacyRecognizer.init,
        startInput: @escaping @MainActor (@escaping AVAudioNodeTapBlock, @escaping @Sendable () -> Void) throws -> Input =
            ReviewDictationLegacyRecorder.startMicrophone,
        finalWait: Duration = .seconds(5)
    ) {
        self.microphoneAuthorized = microphoneAuthorized
        self.speechAuthorized = speechAuthorized
        self.recognizerFor = recognizerFor
        self.startInput = startInput
        self.finalWait = finalWait
    }

    func check(locale: String) async throws {
        guard state == .ready else { throw CancellationError() }
        try Task.checkCancellation()
        try checkAccess()
        guard let local = recognizerFor(locale), local.ready,
              ReviewDictation.hasLocale(locale, in: [local.locale.identifier(.bcp47)]) else {
            throw ReviewDictation.Issue.languageMissing
        }
        recognizer = local
    }

    func record(didStart: () -> Void) async throws -> String {
        guard state == .ready, let recognizer else { throw ReviewDictation.Issue.failed }
        var completed = false
        defer { finishRun(cancelCapture: !completed) }

        try Task.checkCancellation()
        try checkAccess()
        guard recognizer.ready else { throw ReviewDictation.Issue.languageMissing }

        let (results, continuation) = AsyncThrowingStream<String, Error>.makeStream(bufferingPolicy: .bufferingOldest(1))
        let deadline = clock.now + .seconds(30)
        let events = Events(deadline: deadline, results: continuation)
        self.events = events
        let capture = recognizer.capture(context: []) { text, final, failure in
            events.receive(text, final, failure)
        }
        self.capture = capture
        let audio = AudioFeed(capture)
        self.audio = audio
        input = try startInput(audio.tap()) { events.interrupt() }
        state = .recording
        watchInput(until: deadline)
        didStart()

        var iterator = results.makeAsyncIterator()
        let result: String?
        do {
            result = try await iterator.next()
        } catch {
            try Task.checkCancellation()
            try checkAccess()
            throw error
        }
        try Task.checkCancellation()
        try checkAccess()
        guard !events.wasInterrupted else { throw ReviewDictation.Issue.failed }
        guard recognizer.ready else { throw ReviewDictation.Issue.languageMissing }
        guard state == .stopping, let result, result.contains(where: { !$0.isWhitespace }) else {
            throw ReviewDictation.Issue.incomplete
        }
        completed = true
        return result
    }

    func stop() {
        guard state == .recording, let events, let capture else { return }
        do {
            try checkAccess()
            guard input?.isRunning() == true else { throw ReviewDictation.Issue.failed }
            state = .stopping
            guard closeInput() else { throw ReviewDictation.Issue.incomplete }
            let deadline = clock.now + finalWait
            guard events.beginFinishing(until: deadline) else { return }
            capture.finish()
            watchInput(until: deadline)
        } catch {
            events.end(throwing: error)
        }
    }

    func cancel() {
        events?.end(throwing: CancellationError())
        finishRun(cancelCapture: true)
    }

    private func checkAccess() throws {
        guard microphoneAuthorized() else { throw ReviewDictation.Issue.microphone }
        guard speechAuthorized() else { throw ReviewDictation.Issue.speechPermission }
    }

    private func watchInput(until deadline: ContinuousClock.Instant) {
        watch?.cancel()
        watch = Task { [weak self, clock] in
            while !Task.isCancelled {
                do {
                    try await clock.sleep(until: min(deadline, clock.now + .seconds(1)))
                    try Task.checkCancellation()
                } catch { return }
                guard let self, let events = self.events else { return }
                do {
                    try self.checkAccess()
                    if self.state == .recording, self.input?.isRunning() != true {
                        throw ReviewDictation.Issue.failed
                    }
                    if clock.now >= deadline { throw ReviewDictation.Issue.incomplete }
                } catch {
                    events.end(throwing: error)
                    return
                }
            }
        }
    }

    @discardableResult
    private func closeInput() -> Bool {
        let hadAudio = audio?.close() ?? false
        audio = nil
        input?.stop()
        input = nil
        return hadAudio
    }

    private func finishRun(cancelCapture: Bool) {
        state = .ended
        watch?.cancel()
        watch = nil
        closeInput()
        if cancelCapture { capture?.cancel() }
        capture = nil
        recognizer = nil
        events = nil
    }

    private static func startMicrophone(
        tap: @escaping AVAudioNodeTapBlock, interrupt: @escaping @Sendable () -> Void
    ) throws -> Input {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let source = input.outputFormat(forBus: 0)
        let hardware = input.inputFormat(forBus: 0)
        guard source.sampleRate > 0, source.channelCount > 0,
              source.sampleRate == hardware.sampleRate, hardware.channelCount > 0 else {
            throw ReviewDictation.Issue.failed
        }
        let observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { _ in interrupt() }
        input.installTap(onBus: 0, bufferSize: 1024, format: source, block: tap)
        let stop = {
            engine.stop()
            input.removeTap(onBus: 0)
            NotificationCenter.default.removeObserver(observer)
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            stop()
            throw error
        }
        return Input(isRunning: { engine.isRunning }, stop: stop)
    }

    // The tap appends on the audio queue. Closing the feed waits for any in-flight append
    // before the main actor calls endAudio or cancels the recognition task.
    private final class AudioFeed: @unchecked Sendable {
        private let lock = NSLock()
        private var capture: (any LegacySpeechCapture)?
        private var hadAudio = false

        init(_ capture: any LegacySpeechCapture) { self.capture = capture }

        nonisolated func tap() -> AVAudioNodeTapBlock {
            { buffer, _ in
                self.lock.withLock {
                    guard let capture = self.capture, buffer.frameLength > 0 else { return }
                    capture.append(buffer)
                    self.hadAudio = true
                }
            }
        }

        func close() -> Bool {
            lock.withLock {
                capture = nil
                return hadAudio
            }
        }
    }

    // Take the Stop decision at callback receipt, before a hop to the main actor can
    // reorder an unsolicited final or a device change with the user's Stop action.
    private final class Events: @unchecked Sendable {
        private enum Phase {
            case recording(ContinuousClock.Instant)
            case finishing(ContinuousClock.Instant)
            case ended
        }

        private let lock = NSLock()
        private var phase: Phase
        private var interrupted = false
        private let results: AsyncThrowingStream<String, Error>.Continuation

        init(deadline: ContinuousClock.Instant, results: AsyncThrowingStream<String, Error>.Continuation) {
            phase = .recording(deadline)
            self.results = results
        }

        var wasInterrupted: Bool { lock.withLock { interrupted } }

        func beginFinishing(until deadline: ContinuousClock.Instant) -> Bool {
            lock.withLock {
                guard case .recording(let limit) = phase else { return false }
                guard ContinuousClock().now < limit else {
                    finish(throwing: ReviewDictation.Issue.incomplete)
                    return false
                }
                phase = .finishing(deadline)
                return true
            }
        }

        func receive(_ text: String, _ final: Bool, _ failure: LegacySpeechFailure?) {
            guard final || failure != nil else { return }
            lock.withLock {
                if case .ended = phase { return }
                if let failure {
                    finish(throwing: failure == .unavailable ? ReviewDictation.Issue.languageMissing : ReviewDictation.Issue.failed)
                    return
                }
                guard case .finishing(let limit) = phase, ContinuousClock().now < limit else {
                    finish(throwing: ReviewDictation.Issue.incomplete)
                    return
                }
                results.yield(text)
                finish(throwing: nil)
            }
        }

        func interrupt() {
            lock.withLock {
                interrupted = true
                finish(throwing: ReviewDictation.Issue.failed)
            }
        }

        func end(throwing error: Error) { lock.withLock { finish(throwing: error) } }

        private func finish(throwing error: Error?) {
            phase = .ended
            results.finish(throwing: error)
        }
    }
}
