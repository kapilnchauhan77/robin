import Dispatch
import Foundation

enum Headless {
    static func runIfRequested(_ arguments: [String], bundle: Bundle = .main) {
        let version = "--version"
        let list = "--list-models"
        let bench = "--transcribe-bench"
        if arguments.contains(where: {
            $0 == bench || $0.hasPrefix(bench + "=") || $0 == "--locale" || $0.hasPrefix("--locale=") ||
                $0 == "--live" || $0.hasPrefix("--live=")
        }) {
            runTranscribeBench(arguments)
        }
        guard arguments.contains(where: {
            $0 == version || $0 == list || $0.hasPrefix(version + "=") || $0.hasPrefix(list + "=")
        }) else { return }

        if arguments == [version] {
            let shortVersion = bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
            let revision = bundle.object(forInfoDictionaryKey: "RobinRevision") as? String
            var line = "Robin"
            if let shortVersion, !shortVersion.isEmpty { line += " \(shortVersion)" }
            if let revision, !revision.isEmpty, revision != "unknown" { line += " (\(revision))" }
            print(line)
            exit(0)
        }

        guard arguments.first == list, arguments.count <= 2,
              arguments.count == 1 || !arguments[1].hasPrefix("-") else {
            fail("Use --version or --list-models [provider].", status: 2)
        }

        let companion = bundle.bundleURL.appendingPathComponent("Contents/MacOS/robind").path
        var argv = ([companion] + arguments).map { strdup($0) }
        guard argv.allSatisfy({ $0 != nil }) else {
            fail("Could not prepare the model list command.", status: 1)
        }
        // Replace this process so the shell sees the companion's status and signals.
        argv.append(nil)
        execv(companion, &argv)
        fail("Could not run the packaged robind companion.", status: 1)
    }

    private static func runTranscribeBench(_ arguments: [String]) -> Never {
        #if ROBIN_PACKAGED_VOICE_BENCH
        let request: Bench.Request
        do {
            request = try Bench.request(arguments, packaged: true)
        } catch {
            fail(error.text, status: 2)
        }
        guard let speech = TranscribeBench.packagedSpeech() else {
            fail("The offline speech benchmark requires macOS 26 or later on Apple Silicon. Run Robin natively on a supported Mac.", status: 2)
        }
        Task {
            let result = await Bench.run(request, speech: speech)
            Bench.finish(result)
        }
        dispatchMain()
        #else
        fail("Use a packaged Robin build with the offline speech benchmark.", status: 2)
        #endif
    }

    private static func fail(_ message: String, status: Int32) -> Never {
        FileHandle.standardError.write(Data("Robin: \(message)\n".utf8))
        exit(status)
    }
}
