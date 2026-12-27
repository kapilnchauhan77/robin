import AVFoundation
import Speech

@available(macOS 26.0, *)
@MainActor
final class ReviewDictationRecorder: ReviewDictationRecording {
    struct Analysis {
        let start: @MainActor () async throws -> Void
        let finalize: @Sendable () async throws -> Void
        let transcript: @Sendable () async throws -> String
        let cancel: @Sendable () async -> Void
    }

    // The panel creates a new recorder for every attempt.
    private enum State { case ready, starting, recording, stopping, cancelled, finished }

    private var state = State.ready
    private var transcriber: DictationTranscriber?
    private var analyzerCancellation: Task<Void, Never>?
    private var cancelAnalysis: (@Sendable () async -> Void)?
    private var engine: AVAudioEngine?
    private var audio: AsyncStream<AnalyzerInput>.Continuation?
    private var configurationObserver: NSObjectProtocol?
    private var inputIssue: ReviewDictation.Issue?

    func check(locale: String) async throws {
        try requireReady()
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
            throw ReviewDictation.Issue.microphone
        }
        let installed = await DictationTranscriber.installedLocales.map { $0.identifier(.bcp47) }
        guard let match = installed.first(where: { ReviewDictation.hasLocale(locale, in: [$0]) }) else {
            throw ReviewDictation.Issue.languageMissing
        }
        try requireReady()
        let module = DictationTranscriber(locale: Locale(identifier: match), preset: .longDictation)
        guard ReviewDictation.hasLocale(locale, in: module.selectedLocales.map({ $0.identifier(.bcp47) })),
              await AssetInventory.status(forModules: [module]) == .installed else {
            throw ReviewDictation.Issue.languageMissing
        }
        try requireReady()
        transcriber = module
    }

    func record(didStart: () -> Void) async throws -> String {
        try await record(didStart: didStart) {
            guard let transcriber else { throw ReviewDictation.Issue.failed }
            return makeAnalysis(transcriber)
        }
    }

    private func makeAnalysis(_ transcriber: DictationTranscriber) -> Analysis {
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let (stream, continuation) = AsyncStream<AnalyzerInput>.makeStream(bufferingPolicy: .bufferingOldest(64))
        audio = continuation
        return Analysis(start: {
            guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else {
                throw ReviewDictation.Issue.failed
            }
            try self.checkActive()
            try await analyzer.prepareToAnalyze(in: format)
            try self.checkActive()
            try await analyzer.start(inputSequence: stream)
            try self.checkActive()
            guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
                throw ReviewDictation.Issue.microphone
            }
            try self.startMic(format: format, continuation: continuation)
        }, finalize: {
            try await analyzer.finalizeAndFinishThroughEndOfInput()
        }, transcript: {
            var text = ""
            for try await result in transcriber.results where result.isFinal {
                if text.last?.isWhitespace == false,
                   result.text.characters.first?.isWhitespace == false {
                    text += " "
                }
                text += String(result.text.characters)
            }
            return text
        }, cancel: {
            await analyzer.cancelAndFinishNow()
        })
    }

    func record(didStart: () -> Void, makeAnalysis: () throws -> Analysis) async throws -> String {
        try requireReady()
        state = .starting
        defer {
            state = .finished
            transcriber = nil
            cancelAnalysis = nil
            analyzerCancellation = nil
        }
        do {
            let analysis = try makeAnalysis()
            cancelAnalysis = analysis.cancel
            try await analysis.start()
            try checkActive()
            state = .recording
            didStart()
            try checkActive()
            let permissionWatch = Task { [weak self] in
                while !Task.isCancelled {
                    do { try await Task.sleep(for: .seconds(1)) } catch { return }
                    guard let self, self.engine != nil else { return }
                    if AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
                        self.failInput()
                        return
                    }
                }
            }
            defer { permissionWatch.cancel() }

            var transcript = ""
            try await withThrowingTaskGroup(of: String?.self) { group in
                group.addTask { [finalize = analysis.finalize] in
                    try await finalize()
                    return nil
                }
                group.addTask { [transcript = analysis.transcript] in try await transcript() }
                do {
                    while let result = try await group.next() {
                        if let result {
                            try checkActive()
                            guard state == .stopping else { throw ReviewDictation.Issue.failed }
                            transcript = result
                        }
                    }
                } catch {
                    closeInput()
                    group.cancelAll()
                    // End analysis before the task group waits for the result stream to exit.
                    await cancelAnalyzer()?.value
                    throw error
                }
            }
            try checkActive()
            return transcript
        } catch {
            closeInput()
            await cancelAnalyzer()?.value
            try checkActive()
            throw error
        }
    }

    private func requireReady() throws {
        if state == .cancelled { throw CancellationError() }
        guard state == .ready else { throw ReviewDictation.Issue.failed }
        try Task.checkCancellation()
    }

    private func checkActive() throws {
        if let inputIssue { throw inputIssue }
        if state == .cancelled { throw CancellationError() }
        try Task.checkCancellation()
    }

    private func startMic(format: AVAudioFormat, continuation: AsyncStream<AnalyzerInput>.Continuation) throws {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let source = input.outputFormat(forBus: 0)
        let hardware = input.inputFormat(forBus: 0)
        guard source.sampleRate > 0, source.channelCount > 0,
              source.sampleRate == hardware.sampleRate, hardware.channelCount > 0,
              let converter = AVAudioConverter(from: source, to: format) else {
            throw ReviewDictation.Issue.failed
        }
        if source.channelCount > 1 && format.channelCount == 1 { converter.channelMap = [0] }
        let tap = Self.makeAudioTap(
            converter: converter, format: format, sourceSampleRate: source.sampleRate, continuation: continuation
        )
        input.installTap(onBus: 0, bufferSize: 1024, format: source, block: tap)
        self.engine = engine
        engine.prepare()
        try engine.start()
        let engineID = ObjectIdentifier(engine)
        configurationObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self, let engine = self.engine, ObjectIdentifier(engine) == engineID else { return }
                self.failInput()
            }
        }
    }

    // AVAudioEngine invokes the tap off the main actor. Keep both audio callbacks nonisolated.
    private nonisolated static func makeAudioTap(
        converter: AVAudioConverter,
        format: AVAudioFormat,
        sourceSampleRate: Double,
        continuation: AsyncStream<AnalyzerInput>.Continuation
    ) -> AVAudioNodeTapBlock {
        { buffer, _ in
            let frames = AVAudioFrameCount(Double(buffer.frameLength) * format.sampleRate / sourceSampleRate) + 16
            guard let converted = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames) else { return }
            var fed = false
            let outcome = converter.convert(to: converted, error: nil) { _, status in
                if fed { status.pointee = .noDataNow; return nil }
                fed = true
                status.pointee = .haveData
                return buffer
            }
            if outcome != .error, converted.frameLength > 0 { continuation.yield(AnalyzerInput(buffer: converted)) }
        }
    }

    private func failInput() {
        inputIssue = AVCaptureDevice.authorizationStatus(for: .audio) == .authorized ? .failed : .microphone
        cancel()
    }

    func stop() {
        guard state == .recording else { return }
        state = .stopping
        closeInput()
    }

    private func closeInput() {
        if let configurationObserver {
            NotificationCenter.default.removeObserver(configurationObserver)
            self.configurationObserver = nil
        }
        if let engine {
            if AVCaptureDevice.authorizationStatus(for: .audio) != .authorized { inputIssue = .microphone }
            engine.stop()
            engine.inputNode.removeTap(onBus: 0)
            self.engine = nil
        }
        audio?.finish()
        audio = nil
    }

    func cancel() {
        guard state != .cancelled, state != .finished else { return }
        state = .cancelled
        closeInput()
        transcriber = nil
        _ = cancelAnalyzer()
    }

    private func cancelAnalyzer() -> Task<Void, Never>? {
        if let cancelAnalysis {
            self.cancelAnalysis = nil
            analyzerCancellation = Task { await cancelAnalysis() }
        }
        return analyzerCancellation
    }
}
