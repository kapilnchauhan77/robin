import Foundation

@MainActor
protocol ReviewDictationRecording: AnyObject {
    func check(locale: String) async throws
    func record(didStart: () -> Void) async throws -> String
    func stop()
    func cancel()
}

@MainActor
protocol ReviewDictationListening: AnyObject {
    func claimReviewMic(_ id: UUID) -> Bool
    func reviewMicIsPaused(_ id: UUID) async -> Bool
    func releaseReviewMic(_ id: UUID)
}

extension Ears: ReviewDictationListening {}

@MainActor
final class ReviewDictation {
    struct Language {
        let locale: String
        let name: String
    }

    enum Issue: Error {
        case testMode, systemVersion, microphone, speechPermission, languageMissing, listeningBusy, paused, incomplete, failed
    }

    enum State: Equatable {
        case ready, starting, recording, finishing, review(String), unavailable(Issue)

        var capturing: Bool { self == .starting || self == .recording }
    }

    private(set) var state = State.ready {
        didSet { changed(state) }
    }
    var changed: (State) -> Void = { _ in }
    var canRecord: () -> Bool = { false }

    private let testMode: Bool
    private let listening: any ReviewDictationListening
    private var microphoneOwner: UUID?
    private let makeRecorder: () -> (any ReviewDictationRecording)?
    private var recorder: (any ReviewDictationRecording)?
    private var operation: UUID?
    private var job: Task<Void, Never>?

    init(testMode: Bool, listening: any ReviewDictationListening,
         makeRecorder: @escaping () -> (any ReviewDictationRecording)?) {
        self.testMode = testMode
        self.listening = listening
        self.makeRecorder = makeRecorder
    }

    static func choices(_ tongues: Tongues) -> [Language] {
        Tongues.order.compactMap { code in
            guard let tongue = tongues.all[code] else { return nil }
            let name = switch tongue.locale {
            case "es-ES": "Spanish (Spain)"
            case "pt-BR": "Portuguese (Brazil)"
            case "zh-CN": "Chinese (Simplified)"
            default: tongue.englishName
            }
            return Language(locale: tongue.locale, name: name)
        }
    }

    static func hasLocale(_ locale: String, in identifiers: [String]) -> Bool {
        func canonical(_ identifier: String) -> String {
            let exact = Tongues.canonical(identifier)
            // Apple may spell out the default script for Simplified Chinese in China.
            return exact == "zh-hans-cn" ? "zh-cn" : exact
        }
        return identifiers.contains { canonical($0) == canonical(locale) }
    }

    @discardableResult
    func start(_ language: Language, foreground: Bool, paused: Bool) -> Task<Void, Never>? {
        guard foreground, operation == nil, microphoneOwner == nil else { return nil }
        if testMode { state = .unavailable(.testMode); return nil }
        if paused { state = .unavailable(.paused); return nil }
        guard let recorder = makeRecorder() else { state = .unavailable(.systemVersion); return nil }
        let id = UUID()
        operation = id
        self.recorder = recorder
        state = .starting
        let work = Task { [weak self] in
            do {
                try Task.checkCancellation()
                try await recorder.check(locale: language.locale)
                guard self?.operation == id else { return }
                guard let listening = self?.claimMicrophone(id) else { throw Issue.listeningBusy }
                let paused = await listening.reviewMicIsPaused(id)
                guard self?.operation == id else { return }
                guard paused, self?.canRecord() == true else { throw Issue.listeningBusy }
                let text = try await recorder.record {
                    guard self?.operation == id else { return }
                    self?.state = .recording
                }
                guard let self, self.operation == id else { return }
                self.operation = nil
                self.job = nil
                self.recorder = nil
                self.state = .review(text)
            } catch {
                guard let self, self.operation == id else { return }
                self.cancel(to: .unavailable(error as? Issue ?? .failed))
            }
        }
        job = work
        return work
    }

    private func claimMicrophone(_ id: UUID) -> (any ReviewDictationListening)? {
        guard canRecord(), listening.claimReviewMic(id) else { return nil }
        microphoneOwner = id
        return listening
    }

    func stop() {
        if state == .starting { cancel(); return }
        guard state == .recording else { return }
        state = .finishing
        recorder?.stop()
    }

    func focusLost() {
        if state.capturing { cancel() }
    }

    func userPaused() {
        if state.capturing { cancel(to: .unavailable(.paused)) }
    }

    func connectionLost() {
        if operation != nil { cancel() }
    }

    func cancel() { cancel(to: .ready) }

    private func cancel(to next: State) {
        operation = nil
        recorder?.cancel()
        recorder = nil
        job?.cancel()
        job = nil
        if let id = microphoneOwner {
            microphoneOwner = nil
            listening.releaseReviewMic(id)
        }
        state = next
    }
}

/// The review text is a protected suffix. The user edits it in the review panel and writes an instruction before it in Robin.
struct ReviewDictationDraft {
    enum ValidationError: Error {
        case empty, tooLong
    }

    let suffix: String

    init?(_ text: String) {
        guard let draft = try? Self(validating: text) else { return nil }
        self = draft
    }

    init(validating text: String) throws(ValidationError) {
        let line = text.replacingOccurrences(of: "\r\n", with: " ")
            .replacingOccurrences(of: "\n", with: " ").replacingOccurrences(of: "\r", with: " ")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !line.isEmpty else { throw .empty }
        guard line.unicodeScalars.count < BarText.limit else { throw .tooLong }
        suffix = " " + line
    }

    func permitsEdit(in text: String, range: NSRange) -> Bool {
        guard matchesSuffix(in: text) else { return false }
        let boundary = text.utf16.count - suffix.utf16.count
        return range.location <= boundary && range.length <= boundary - range.location
    }

    func submission(in text: String, pasted: [Range<Int>]) -> (text: String, pasted: [Range<Int>])? {
        guard matchesSuffix(in: text) else { return nil }
        let boundary = text.unicodeScalars.count - suffix.unicodeScalars.count
        let pastedInstruction = pasted.compactMap { range -> Range<Int>? in
            guard range.lowerBound < boundary else { return nil }
            return range.lowerBound..<min(range.upperBound, boundary)
        }
        let instruction = text.unicodeScalars.prefix(boundary).enumerated()
        guard instruction.contains(where: { index, scalar in
            !scalar.properties.isWhitespace && !pastedInstruction.contains(where: { $0.contains(index) })
        }) else { return nil }
        let result = BarText.prepare(text, pasted: pastedInstruction + [boundary..<text.unicodeScalars.count])
        // The wire limit must leave the whole reviewed passage intact.
        guard result.pasted.last?.count == suffix.unicodeScalars.count else { return nil }
        return result
    }

    func matchesSuffix(in text: String) -> Bool {
        text.utf16.suffix(suffix.utf16.count).elementsEqual(suffix.utf16)
    }
}
