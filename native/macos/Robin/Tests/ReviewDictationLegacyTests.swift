import AVFoundation
import Foundation

@main
@MainActor
struct ReviewDictationLegacyTests {
    static func main() async {
        await deniedAndUnavailable()
        await interruptedRuns()
        await controlledStop()
        print("Legacy review dictation checks passed")
    }

    private static func deniedAndUnavailable() async {
        let fixture = Fixture()
        for (mic, speech, locale, ready, issue) in [
            (false, true, "es-ES", true, ReviewDictation.Issue.microphone),
            (true, false, "es-ES", true, .speechPermission),
            (true, true, "es-MX", true, .languageMissing),
            (true, true, "es-ES", false, .languageMissing)
        ] {
            fixture.mic = mic
            fixture.speech = speech
            fixture.recognizer.locale = Locale(identifier: locale)
            fixture.recognizer.ready = ready
            await fixture.start().value
            expect(fixture.session.state == .unavailable(issue), "access or exact local locale is refused")
            expect(fixture.listening.claims == 0 && fixture.recognizer.captures.isEmpty,
                   "a refused preflight never touches the listener or starts recognition")
        }

        fixture.mic = true
        fixture.speech = true
        fixture.recognizer.ready = true
        fixture.listening.onPause = { fixture.speech = false }
        await fixture.start().value
        fixture.listening.onPause = nil
        expect(fixture.session.state == .unavailable(.speechPermission), "permission is checked after the pause")
        expect(fixture.listening.releases == 1 && fixture.recognizer.captures.isEmpty,
               "access lost during handoff releases the claim without capture")
    }

    private static func interruptedRuns() async {
        let fixture = Fixture()
        for mode in ["early final", "no audio", "cancel", "permission", "timeout", "late final", "recognizer failure"] {
            fixture.finalWait = (mode == "timeout" || mode == "late final") ? .zero : .seconds(5)
            let work = fixture.start()
            await fixture.whenRecording()
            let capture = fixture.recognizer.captures.last!
            if mode != "no audio" { fixture.sample() }
            if mode == "early final" { capture.emit(final: true) }
            fixture.session.stop()
            expect(!fixture.inputOpen, "Stop closes the microphone before finalization")
            fixture.sample()
            expect(capture.appended == (mode == "no audio" ? 0 : 1), "a late tap cannot append")
            switch mode {
            case "cancel": fixture.session.cancel()
            case "permission": fixture.speech = false
            default: break
            }
            if mode != "timeout" {
                capture.emit(final: true, failure: mode == "recognizer failure" ? .retry : nil)
            }
            await work.value
            let expected: ReviewDictation.State = switch mode {
            case "cancel": .ready
            case "recognizer failure": .unavailable(.failed)
            case "permission": .unavailable(.speechPermission)
            default: .unavailable(.incomplete)
            }
            expect(fixture.session.state == expected, "interrupted or incomplete capture never enters review")
            expect(fixture.listening.owner == nil && capture.cancels == 1,
                   "discard closes the capture and releases the listener once")
            if mode == "timeout" { capture.emit(final: true) }
            fixture.speech = true
        }

        let route = fixture.start()
        await fixture.whenRecording()
        let old = fixture.recognizer.captures.last!
        fixture.sample()
        let oldRoute = fixture.interrupt
        oldRoute?()
        fixture.session.stop()
        old.emit(final: true)
        await route.value
        expect(fixture.session.state == .unavailable(.failed) && !fixture.inputOpen &&
               fixture.listening.owner == nil, "route interruption wins over Stop and final")

        fixture.finalWait = .seconds(5)
        let retry = fixture.start()
        await fixture.whenRecording()
        let fresh = fixture.recognizer.captures.last!
        fixture.sample()
        fixture.session.stop()
        old.emit(final: true)
        oldRoute?()
        fresh.emit("new sample", final: true)
        await retry.value
        expect(fresh !== old && fixture.session.state == .review("new sample"), "retry accepts only the new final")
        fixture.session.cancel()
        expect(fixture.listening.claims == fixture.listening.releases, "retry closes its own listener claim")
    }

    private static func controlledStop() async {
        let fixture = Fixture()
        let work = fixture.start()
        await fixture.whenRecording()
        let capture = fixture.recognizer.captures.last!
        fixture.sample()
        capture.emit(final: false)
        capture.onFinish = { expect(!fixture.inputOpen, "recognition finishes after microphone release") }
        fixture.session.stop()
        capture.onFinish = nil
        expect(capture.finishes == 1 && fixture.session.state == .finishing, "Stop ends input and waits for a final")
        capture.emit("yes", final: true)
        await work.value
        expect(fixture.session.state == .review("yes") && fixture.listening.owner != nil,
               "final text enters review and retains the listener claim")
        guard case .review(let text) = fixture.session.state else { fatalError("FAIL: expected an editable review") }
        let draft = ReviewDictationDraft(text)!
        expect(draft.submission(in: draft.suffix, pasted: []) == nil, "review text alone cannot submit or approve")
        fixture.session.cancel()
        expect(fixture.listening.releases == 1 && !fixture.inputOpen, "close releases the microphone claim")
    }

    nonisolated private static func expect(_ accepted: Bool, _ check: String) {
        if !accepted {
            print("FAIL: \(check)")
            exit(1)
        }
    }

    @MainActor
    private final class Fixture {
        let listening = Listening()
        let recognizer = Recognizer()
        var mic = true
        var speech = true
        var finalWait = Duration.seconds(5)
        var inputOpen = false
        var interrupt: (@Sendable () -> Void)?
        private var tap: AVAudioNodeTapBlock?
        private var recording: AsyncStream<Void>.Continuation?
        lazy var session = ReviewDictation(testMode: false, listening: listening) { [unowned self] in
            ReviewDictationLegacyRecorder(
                microphoneAuthorized: { self.mic },
                speechAuthorized: { self.speech },
                recognizerFor: { _ in self.recognizer },
                startInput: { tap, interrupt in
                    expect(self.listening.owner != nil && self.listening.acknowledged,
                           "audio input starts only after the listener acknowledges its pause")
                    self.tap = tap
                    self.interrupt = interrupt
                    self.inputOpen = true
                    return .init(isRunning: { self.inputOpen }, stop: { self.inputOpen = false })
                },
                finalWait: finalWait
            )
        }

        func start() -> Task<Void, Never> {
            session.canRecord = { true }
            session.changed = { [weak self] (state: ReviewDictation.State) in
                if state == .recording || !state.capturing { self?.recording?.yield() }
            }
            return session.start(.init(locale: "es-ES", name: "Spanish (Spain)"), foreground: true, paused: false)!
        }

        func whenRecording() async {
            if session.state == .starting {
                let (stream, continuation) = AsyncStream<Void>.makeStream()
                recording = continuation
                var iterator = stream.makeAsyncIterator()
                _ = await iterator.next()
                recording = nil
            }
            expect(session.state == .recording, "session reached recording")
        }

        func sample() {
            let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
            let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 8)!
            buffer.frameLength = 8
            tap?(buffer, AVAudioTime(sampleTime: 0, atRate: 16_000))
        }
    }

    @MainActor
    private final class Listening: ReviewDictationListening {
        var owner: UUID?
        var acknowledged = false
        var onPause: (() -> Void)?
        var claims = 0
        var releases = 0

        func claimReviewMic(_ id: UUID) -> Bool {
            guard owner == nil else { return false }
            owner = id
            claims += 1
            return true
        }
        func reviewMicIsPaused(_ id: UUID) async -> Bool {
            onPause?()
            acknowledged = owner == id
            return acknowledged
        }
        func releaseReviewMic(_ id: UUID) {
            expect(owner == id, "release matches current claim")
            owner = nil
            acknowledged = false
            releases += 1
        }
    }

    private final class Recognizer: LegacySpeechRecognizer {
        var locale = Locale(identifier: "es-ES")
        var ready = true
        var captures: [Capture] = []

        func capture(context: [String],
                     result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture {
            ReviewDictationLegacyTests.expect(context.isEmpty, "review capture has no command context")
            let capture = Capture(result: result)
            captures.append(capture)
            return capture
        }
    }

    private final class Capture: LegacySpeechCapture {
        let result: @Sendable (String, Bool, LegacySpeechFailure?) -> Void
        var appended = 0
        var finishes = 0
        var cancels = 0
        var onFinish: (() -> Void)?

        init(result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) { self.result = result }
        func append(_ buffer: AVAudioPCMBuffer) { appended += 1 }
        func finish() {
            finishes += 1
            onFinish?()
        }
        func cancel() { cancels += 1 }
        func emit(_ text: String = "sample", final: Bool, failure: LegacySpeechFailure? = nil) {
            result(text, final, failure)
        }
    }
}
