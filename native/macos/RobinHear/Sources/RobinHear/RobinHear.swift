import CoreML
import Darwin
import FluidAudio
import Foundation

#if !os(macOS) || !arch(arm64)
#error("RobinHear requires Apple silicon and macOS")
#endif

@main
struct RobinHear {
    private enum RecognitionError: Error {
        case unavailableModel, incompleteTranscript
    }

    @MainActor
    static func main() async {
        signal(SIGPIPE, SIG_IGN)

        // The pinned Cohere loader logs model paths at info level.
        AppLogger.mirrorsToConsole = false
        AppLogger.minimumLevel = .fault

        let status = await HearSession.run(arguments: Array(CommandLine.arguments.dropFirst())) { options in
            let directory = options.modelDirectory
            guard try directory.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
                throw RecognitionError.unavailableModel
            }
            let models = try await CoherePipeline.loadModels(
                encoderDir: directory,
                decoderDir: directory,
                vocabDir: directory,
                model: .transcribe2Nano,
                computeUnits: .cpuAndNeuralEngine,
                wordTimestamps: false
            )
            let pipeline = CoherePipeline()
            return { samples in
                guard samples.contains(where: { $0 != 0 }) else { return "" }
                let result = try await pipeline.transcribeLong(
                    audio: samples,
                    models: models,
                    language: options.language,
                    transcriptMode: options.mode
                )
                // A decode budget failure must not hand a partial utterance to the caller.
                guard result.cappedWindows == 0 else { throw RecognitionError.incompleteTranscript }
                return result.text
            }
        }
        exit(status)
    }
}
