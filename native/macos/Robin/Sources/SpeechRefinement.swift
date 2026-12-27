@preconcurrency import AVFoundation
import Foundation
import Speech

enum VoiceAccuracy: String, Sendable {
    case apple, best
}

enum SpeechRefinementStatus: Equatable, Sendable {
    case waiting, unsupported, nonEnglish, checking
    case missing(String), ready(String), failed(String)

    var canEnable: Bool {
        if case .ready = self { return true }
        return false
    }
}

/// Ears owns the stream. The buffers in this snapshot have already been handed to
/// the primary analyzer and are immutable. The time coordinates are in that stream.
struct RefinementAudio: @unchecked Sendable {
    private let buffers: [AVAudioPCMBuffer]
    private let bufferStart: Double
    private let range: Range<Double>
    var duration: Double { range.upperBound - range.lowerBound }
    var format: AVAudioFormat? { buffers.first?.format }

    init(buffers: [AVAudioPCMBuffer], bufferStart: Double, range: Range<Double>) {
        self.buffers = buffers
        self.bufferStart = bufferStart
        self.range = range
    }

    fileprivate func cursor() -> Cursor {
        Cursor(buffers: buffers[...], start: bufferStart, range: range)
    }

    func feed(_ consume: (AVAudioPCMBuffer) throws -> Void) throws {
        var cursor = cursor()
        while let buffer = try cursor.next() { try consume(buffer) }
    }

    fileprivate struct Cursor {
        var buffers: ArraySlice<AVAudioPCMBuffer>
        var start: Double
        let range: Range<Double>

        // Copy only when the requested interval cuts through a buffer.
        mutating func next() throws -> AVAudioPCMBuffer? {
            while start < range.upperBound, let buffer = buffers.popFirst() {
                try Task.checkCancellation()
                let rate = buffer.format.sampleRate
                let end = start + Double(buffer.frameLength) / rate
                defer { start = end }
                if end <= range.lowerBound { continue }
                let lower = Int(max(0, (range.lowerBound - start) * rate).rounded(.up))
                let upper = min(Int(buffer.frameLength), Int(((range.upperBound - start) * rate).rounded(.down)))
                guard lower < upper else { continue }
                if lower == 0, upper == Int(buffer.frameLength) { return buffer }

                let count = AVAudioFrameCount(upper - lower)
                guard let cropped = AVAudioPCMBuffer(pcmFormat: buffer.format, frameCapacity: count) else {
                    throw SpeechRefinementBackend.Failure.audio
                }
                cropped.frameLength = count
                let stride = Int(buffer.format.streamDescription.pointee.mBytesPerFrame)
                let original = UnsafeMutableAudioBufferListPointer(buffer.mutableAudioBufferList)
                for (index, output) in UnsafeMutableAudioBufferListPointer(cropped.mutableAudioBufferList).enumerated() {
                    guard let source = original[index].mData, let target = output.mData else {
                        throw SpeechRefinementBackend.Failure.audio
                    }
                    memcpy(target, source.advanced(by: lower * stride), Int(count) * stride)
                }
                return cropped
            }
            return nil
        }
    }
}

struct SpeechRefinementBackend: Sendable {
    struct Prepared: Sendable {
        let recognize: @Sendable (RefinementAudio) async throws -> String?
    }

    let available: @Sendable (String) async -> Bool
    let prepare: @Sendable (String) async throws -> Prepared

    enum Failure: Error { case assets, audio }

    static var installedApple: Self? {
        #if arch(arm64)
        if #available(macOS 26, *) {
            return Self(available: { locale in await module(locale) != nil }, prepare: prepareApple)
        }
        #endif
        return nil
    }

    private struct PreparedFormat: @unchecked Sendable {
        let value: AVAudioFormat
    }

    @available(macOS 26, *)
    private static func prepareApple(_ locale: String) async throws -> Prepared {
        guard let module = await module(locale) else { throw Failure.assets }
        try Task.checkCancellation()
        let analyzer = SpeechAnalyzer(modules: [module], options: .init(priority: .userInitiated, modelRetention: .whileInUse))
        return try await withTaskCancellationHandler {
            do {
                guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module]) else {
                    throw Failure.audio
                }
                try Task.checkCancellation()
                try await analyzer.prepareToAnalyze(in: format)
                try Task.checkCancellation()
                let preparedFormat = PreparedFormat(value: format)
                return Prepared { audio in
                    try await recognize(module, analyzer: analyzer, format: preparedFormat.value, audio: audio)
                }
            } catch {
                await analyzer.cancelAndFinishNow()
                throw error
            }
        } onCancel: {
            Task { await analyzer.cancelAndFinishNow() }
        }
    }

    @available(macOS 26, *)
    private static func module(_ identifier: String) async -> SpeechTranscriber? {
        guard !Task.isCancelled,
              SpeechTranscriber.isAvailable,
              let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: identifier)),
              locale.identifier(.bcp47) == identifier, !Task.isCancelled,
              await SpeechTranscriber.installedLocales.contains(where: { $0.identifier(.bcp47) == identifier }),
              !Task.isCancelled else { return nil }
        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        guard transcriber.selectedLocales.map({ $0.identifier(.bcp47) }) == [identifier] else { return nil }
        let status = await AssetInventory.status(forModules: [transcriber])
        let ready = await assetsReady(status: status) {
            // Inspect the request without starting an installation.
            try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) != nil
        }
        return ready ? transcriber : nil
    }

    @available(macOS 26, *)
    static func assetsReady(status: AssetInventory.Status, needsDownload: @Sendable () async throws -> Bool) async -> Bool {
        // An installed locale can report .supported. Both statuses need a nil request.
        guard !Task.isCancelled, status == .installed || status == .supported else { return false }
        return (try? await needsDownload()) == false && !Task.isCancelled
    }

    @available(macOS 26, *)
    private static func recognize(_ module: SpeechTranscriber, analyzer: SpeechAnalyzer,
                                  format: AVAudioFormat, audio: RefinementAudio) async throws -> String? {
        let source = try PCMInput(audio: audio, format: format)
        // Let the analyzer pull and convert one buffer at a time. We never queue
        // a second copy of the whole utterance during format conversion.
        let input = AsyncThrowingStream<AnalyzerInput, any Error>(unfolding: { try source.next() })
        return try await withTaskCancellationHandler {
            async let transcript = read(module)
            do {
                try Task.checkCancellation()
                guard let end = try await analyzer.analyzeSequence(input) else { throw Failure.audio }
                try await analyzer.finalizeAndFinish(through: end)
                try Task.checkCancellation()
            } catch {
                await analyzer.cancelAndFinishNow()
                throw error
            }
            return try await transcript
        } onCancel: {
            Task { await analyzer.cancelAndFinishNow() }
        }
    }

    @available(macOS 26, *)
    private final class PCMInput: @unchecked Sendable {
        private let lock = NSLock()
        private var cursor: RefinementAudio.Cursor
        private let converter: AVAudioConverter?
        private let format: AVAudioFormat

        init(audio: RefinementAudio, format: AVAudioFormat) throws {
            guard let source = audio.format else { throw Failure.audio }
            cursor = audio.cursor()
            self.format = format
            converter = source == format ? nil : AVAudioConverter(from: source, to: format)
            if source != format && converter == nil { throw Failure.audio }
        }

        func next() throws -> AnalyzerInput? {
            try lock.withLock {
                while let buffer = try cursor.next() {
                    if let converter {
                        let converted = try SpeechRefinementBackend.convert(buffer, with: converter, to: format)
                        if converted.frameLength > 0 { return AnalyzerInput(buffer: converted) }
                    } else {
                        return AnalyzerInput(buffer: buffer)
                    }
                }
                return nil
            }
        }
    }

    @available(macOS 26, *)
    private static func read(_ module: SpeechTranscriber) async throws -> String {
        var pieces: [String] = []
        for try await result in module.results where result.isFinal {
            try Task.checkCancellation()
            pieces.append(String(result.text.characters))
        }
        return pieces.joined(separator: " ")
    }

    private static func convert(_ buffer: AVAudioPCMBuffer, with converter: AVAudioConverter,
                                to format: AVAudioFormat) throws -> AVAudioPCMBuffer {
        let capacity = AVAudioFrameCount(ceil(Double(buffer.frameLength) * format.sampleRate / buffer.format.sampleRate)) + 32
        guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { throw Failure.audio }
        let feed = ConverterInput(buffer)
        let status = converter.convert(to: output, error: nil) { _, status in
            let input = feed.take()
            status.pointee = input == nil ? .noDataNow : .haveData
            return input
        }
        guard status != .error else { throw Failure.audio }
        return output
    }

    /// AVAudioConverter's callback can consume each input once.
    private final class ConverterInput: @unchecked Sendable {
        private let lock = NSLock()
        private var buffer: AVAudioPCMBuffer?
        init(_ buffer: AVAudioPCMBuffer) { self.buffer = buffer }
        func take() -> AVAudioPCMBuffer? {
            lock.withLock { defer { buffer = nil }; return buffer }
        }
    }
}

enum SpeechRefinementText {
    private static func words(_ text: String) -> [String] {
        text.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
    }

    static func accept(_ candidate: String, original: String, names: [String]) -> String? {
        let text = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
        guard text.utf8.count <= 4000, !text.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains) else { return nil }
        let before = words(original), after = words(text)
        guard before.count >= 4, !after.isEmpty else { return nil }

        if text.range(of: #"(?i)^(?:(?:hey |okay |ok )?rob[iy]n[, ]+)?(?:please )?(?:stop|no|(?:no[, ]+)?(?:don['’]?t|do not) send)(?: (?:it|that|please))?[.!?]?$"#,
                      options: .regularExpression) != nil { return text }
        if text.range(of: #"(?i)^(?:(?:hey |okay |ok )?rob[iy]n[, ]+)?(?:yes|ok(?:ay)?|approve|go ahead|send it)(?:[, ]+please)?[.!?]?$"#,
                      options: .regularExpression) != nil { return nil }

        guard after.count >= max(3, (before.count + 1) / 2), after.count <= before.count + max(3, before.count / 2),
              Set(after).count * 2 >= after.count,
              !zip(after, zip(after.dropFirst(), after.dropFirst(2))).contains(where: { $0.0 == $0.1.0 && $0.0 == $0.1.1 }) else { return nil }

        let common = Set(before).intersection(after)
        guard common.count >= min(4, max(2, before.count / 3)) else { return nil }
        let oldPhrase = " " + before.joined(separator: " ") + " "
        let newPhrase = " " + after.joined(separator: " ") + " "
        for name in names where !name.isEmpty {
            let phrase = " " + words(name).joined(separator: " ") + " "
            if phrase.count > 2, oldPhrase.contains(phrase), !newPhrase.contains(phrase) { return nil }
        }
        return text
    }
}
