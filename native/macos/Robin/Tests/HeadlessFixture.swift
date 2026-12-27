// These types stand in for the GUI startup dependencies of RobinMain.
struct FixtureSettings {
    static func parse(_ arguments: [String]) -> FixtureSettings? { nil }
    func run() { fatalError("Unexpected fixture startup") }
}

struct FixtureFlags {
    static func parse() -> FixtureFlags { FixtureFlags() }
    var testRun: Bool { false }
}

enum FixtureLogFile {
    static func redirectStderr() { print("fixture log startup") }
}

@MainActor
final class FixtureApplication {
    static let shared = FixtureApplication()
    var delegate: FixtureController?
    enum Policy { case accessory }
    func setActivationPolicy(_ policy: Policy) {}
    func run() { print("fixture GUI startup") }
}

final class FixtureController {}

#if ROBIN_PACKAGED_VOICE_BENCH
import Foundation
import AVFoundation

// Stand in for the OS capability and speech model. The file feed, Ears events, scorer and entry are real.
enum TranscribeBench {
    static func packagedSpeech() -> Bench.Speech? {
        guard ProcessInfo.processInfo.environment["ROBIN_FIXTURE_NO_SPEECH"] != "1" else { return nil }
        return Bench.Speech(
            installed: { ["en-US", "de-DE"] },
            transcribe: { _, locale in
                if ProcessInfo.processInfo.environment["ROBIN_FIXTURE_REPLAY"] == "preflight" {
                    throw FixtureError.recognition
                }
                return locale.identifier(.bcp47) == "de-DE" ? "fixture-private one" : "one"
            },
            replay: { audio, locale in
                let mode = ProcessInfo.processInfo.environment["ROBIN_FIXTURE_REPLAY"]
                let (results, output) = AsyncStream<Ears.ReplayRecognition>.makeStream()
                let probe = ReplayProbe()
                let phrase = "Robin, open fixture-private"
                let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
                let backend = Ears.ReplayAnalyzer(
                    format: format,
                    start: { _ in
                        let text = locale.identifier(.bcp47) == "de-DE" ? phrase : "fixture-private"
                        output.yield(.init(text: text, final: false, parts: [(text, 0, 0.10)]))
                    },
                    feed: { probe.record($0) },
                    endInput: {},
                    read: { receive in
                        for await result in results {
                            receive(result)
                            if mode == "timeout" { try await Task.sleep(for: .seconds(10)) }
                            if mode == "error" { throw FixtureError.recognition }
                        }
                    },
                    forceFinal: {
                        if mode != "partial-only" {
                            let final = Ears.ReplayRecognition(text: phrase, final: true, parts: [(phrase, 0, 0.10)])
                            output.yield(final)
                            output.yield(final)
                        }
                    },
                    finish: {
                        guard probe.fed(frames: Int(audio.samples.frameLength) + 19_200) else {
                            throw FixtureError.input
                        }
                        if mode == "untimed" {
                            output.yield(.init(text: phrase, final: true, parts: [(phrase, 0, 0.10)]))
                        }
                        output.finish()
                    },
                    cancel: {
                        probe.cancel()
                        output.finish()
                    })
                do {
                    return try await Ears.replay(audio, analyzer: backend,
                                                 timeout: mode == "timeout" ? .milliseconds(30) : .seconds(5))
                } catch {
                    if !probe.wasCancelled, mode == "error" { throw Bench.ReplayError.timeout }
                    guard probe.wasCancelled else { throw FixtureError.cleanup }
                    throw error
                }
            }
        )
    }

    private enum FixtureError: Error { case recognition, cleanup, input }

    private final class ReplayProbe: @unchecked Sendable {
        private let lock = NSLock()
        private var cancelled = false
        private var frames = 0
        private var lastSample: Float?
        var wasCancelled: Bool { lock.withLock { cancelled } }
        func cancel() { lock.withLock { cancelled = true } }
        func record(_ buffer: AVAudioPCMBuffer) {
            lock.withLock {
                frames += Int(buffer.frameLength)
                lastSample = buffer.floatChannelData?[0][Int(buffer.frameLength) - 1]
            }
        }
        func fed(frames expected: Int) -> Bool { lock.withLock { frames == expected && lastSample == 0 } }
    }
}
#endif
