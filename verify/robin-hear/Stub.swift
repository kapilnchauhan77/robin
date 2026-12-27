import Darwin
import Foundation

private struct StubError: Error {
    let detail: String
}

@main
struct Stub {
    @MainActor
    static func main() async {
        let status = await HearSession.run(arguments: Array(CommandLine.arguments.dropFirst())) { options in
            return { audio in
                if audio.first == -1 {
                    throw StubError(detail: options.modelDirectory.path)
                }
                let first = Int((audio.first ?? 0) * 32_768)
                let last = Int((audio.last ?? 0) * 32_768)
                return "\(options.language.rawValue)/\(options.mode.rawValue)\n\(audio.count):\(first):\(last)"
            }
        }
        exit(status)
    }
}
