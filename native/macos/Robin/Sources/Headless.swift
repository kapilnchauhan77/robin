import Foundation

enum Headless {
    static func runIfRequested(_ arguments: [String], bundle: Bundle = .main) {
        let version = "--version"
        let list = "--list-models"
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

    private static func fail(_ message: String, status: Int32) -> Never {
        FileHandle.standardError.write(Data("Robin: \(message)\n".utf8))
        exit(status)
    }
}
