import AVFoundation
import Combine
import Foundation
import Speech

enum SpeechBackend {
    static var usesAnalyzer: Bool {
        #if arch(arm64)
        if #available(macOS 26, *) { return true }
        #endif
        return false
    }
}

enum SpeechBackendModels {
    static var current: any SpeechModels {
        if #available(macOS 26, *), SpeechBackend.usesAnalyzer { return AppleSpeechModels() }
        return LegacySpeechModels()
    }
}

@MainActor
final class LegacySpeechPermission: ObservableObject {
    @Published private(set) var status: SFSpeechRecognizerAuthorizationStatus
    @Published private(set) var pending = false
    @Published private(set) var enabled: Bool
    @Published private(set) var waitingForSystem = false
    var changed: (Bool) -> Void = { _ in }
    private var requestID = 0
    private let currentStatus: () -> SFSpeechRecognizerAuthorizationStatus
    private let request: (@escaping @Sendable (SFSpeechRecognizerAuthorizationStatus) -> Void) -> Void

    init(currentStatus: @escaping () -> SFSpeechRecognizerAuthorizationStatus = SFSpeechRecognizer.authorizationStatus,
         request: @escaping (@escaping @Sendable (SFSpeechRecognizerAuthorizationStatus) -> Void) -> Void = SFSpeechRecognizer.requestAuthorization) {
        self.currentStatus = currentStatus
        self.request = request
        let current = currentStatus()
        status = current
        enabled = current == .authorized
    }

    func allow() {
        guard !waitingForSystem else { return }
        status = currentStatus()
        guard status == .notDetermined else {
            enabled = status == .authorized
            changed(enabled)
            return
        }
        pending = true
        waitingForSystem = true
        requestID += 1
        let id = requestID
        request { [weak self] status in
            DispatchQueue.main.async { self?.complete(status, id: id) }
        }
    }

    func cancel() { pending = false }

    private func complete(_ status: SFSpeechRecognizerAuthorizationStatus, id: Int) {
        guard id == requestID, waitingForSystem else { return }
        waitingForSystem = false
        self.status = status
        guard pending else { return }
        pending = false
        enabled = status == .authorized
        changed(enabled)
    }
}

/// One utterance. Partials guide endpoint timing and never become a wire message.
struct LegacySpeechTurn {
    enum State {
        case capturing
        case ending(Double)
        case earlyFinal(String)
        case incomplete
    }

    let id: Int
    let context: Daemon.SpeechContext
    let started: Double
    var partial = ""
    var appendedAt = 0.0
    var state = State.capturing
}

enum LegacySpeechFailure: Sendable {
    case retry, unavailable

    init(_ error: NSError) {
        // Speech's public task header documents the missing-assets, disabled-dictation and authorization codes.
        switch (error.domain, error.code) {
        case ("kLSRErrorDomain", 102), ("kLSRErrorDomain", 201), ("kAFAssistantErrorDomain", 1700):
            self = .unavailable
        default:
            self = .retry
        }
    }
}

protocol LegacySpeechCapture: AnyObject {
    func append(_ buffer: AVAudioPCMBuffer)
    func finish()
    func cancel()
}

protocol LegacySpeechRecognizer: AnyObject {
    var locale: Locale { get }
    var ready: Bool { get }
    func capture(context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture
}

private final class AppleLegacyCapture: LegacySpeechCapture {
    private let request: SFSpeechAudioBufferRecognitionRequest
    private let task: SFSpeechRecognitionTask

    init(recognizer: SFSpeechRecognizer, context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) {
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = true
        request.taskHint = .dictation
        request.contextualStrings = context
        self.request = request
        task = recognizer.recognitionTask(with: request) { value, error in
            result(value?.bestTranscription.formattedString ?? "", value?.isFinal == true,
                   error.map { LegacySpeechFailure($0 as NSError) })
        }
    }

    func append(_ buffer: AVAudioPCMBuffer) { request.append(buffer) }
    func finish() { request.endAudio() }
    func cancel() { task.cancel() }
}

final class AppleLegacyRecognizer: LegacySpeechRecognizer {
    private let recognizer: SFSpeechRecognizer

    init?(_ locale: String) {
        guard let recognizer = LegacySpeechModels.recognizer(locale) else { return nil }
        self.recognizer = recognizer
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 1
        recognizer.queue = queue
    }

    var locale: Locale { recognizer.locale }
    var ready: Bool {
        recognizer.isAvailable && recognizer.supportsOnDeviceRecognition && SFSpeechRecognizer.authorizationStatus() == .authorized
    }

    func capture(context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture {
        AppleLegacyCapture(recognizer: recognizer, context: context, result: result)
    }
}

struct LegacySpeechModels: SpeechModels {
    let canInstall = false

    static func recognizer(_ locale: String) -> SFSpeechRecognizer? {
        guard SFSpeechRecognizer.authorizationStatus() == .authorized,
              let supported = SFSpeechRecognizer.supportedLocales().first(where: {
                  Tongues.canonical($0.identifier(.bcp47)) == Tongues.canonical(locale)
              }),
              let recognizer = SFSpeechRecognizer(locale: supported),
              Tongues.canonical(recognizer.locale.identifier(.bcp47)) == Tongues.canonical(locale),
              recognizer.supportsOnDeviceRecognition, recognizer.isAvailable else { return nil }
        return recognizer
    }

    func installed(_ locale: String) async -> Bool { Self.recognizer(locale) != nil }
    func install(_ locale: String, progress: @escaping @Sendable (Double) -> Void) async throws { throw SpeechModelUnavailable() }
    func probe(_ locale: String) async throws {
        guard Self.recognizer(locale) != nil else { throw SpeechModelUnavailable() }
    }
    func reserve(_ locale: String) async -> Bool { true }
    func release(_ locale: String) async {}
}
