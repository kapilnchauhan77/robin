import AVFoundation
import Foundation
import Speech

/// `--transcribe-bench <clipdir> --locale en-IN`: the offline voice bench, see bench.swift and README.md.
/// The recogniser is configured as in Robin's Ears.swift (`prepareAnalyzer`): DictationTranscriber with
/// `progressiveShortDictation` and `audioTimeRange`. No vocabulary or other context is given, and a fresh analyzer
/// reads each clip. A model that is not on this Mac is refused before recognition, and the bench never fetches it.
#if !ROBIN_PACKAGED_VOICE_BENCH
@main
#endif
enum TranscribeBench {
    #if ROBIN_PACKAGED_VOICE_BENCH
    static func packagedSpeech() -> Bench.Speech? {
        #if arch(arm64)
        if #available(macOS 26, *) {
            var packaged = speech()
            packaged.replay = { audio, locale in try await Ears.replay(audio, locale: locale) }
            return packaged
        }
        #endif
        return nil
    }
    #else
    static func main() async {
        guard #available(macOS 26, *) else {
            Bench.finish((2, "the offline speech benchmark requires macOS 26 or later"))
        }
        let result = await Bench.run(Array(CommandLine.arguments.dropFirst()), speech: speech())
        Bench.finish(result)
    }
    #endif

    @available(macOS 26, *)
    private static func speech() -> Bench.Speech {
        Bench.Speech(
            installed: { await DictationTranscriber.installedLocales.map { $0.identifier(.bcp47) } },
            transcribe: { url, locale in
                var preset = DictationTranscriber.Preset.progressiveShortDictation
                preset.attributeOptions.insert(.audioTimeRange)
                let transcriber = DictationTranscriber(locale: locale, preset: preset)
                let file = try AVAudioFile(forReading: url)
                let analyzer = SpeechAnalyzer(modules: [transcriber], options: .init(priority: .high, modelRetention: .processLifetime))
                // Each final result is one stretch of the clip, so the final texts together are the clip once.
                let finals = Task { () -> [String] in
                    var texts: [String] = []
                    for try await r in transcriber.results where r.isFinal { texts.append(String(r.text.characters)) }
                    return texts
                }
                do {
                    try await analyzer.start(inputAudioFile: file, finishAfterFile: true)
                    return try await finals.value.joined(separator: " ")
                } catch {
                    finals.cancel()
                    await analyzer.cancelAndFinishNow()
                    _ = await finals.result
                    throw error
                }
            })
    }
}
