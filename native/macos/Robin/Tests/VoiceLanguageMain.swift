import Foundation

// The entry point of scripts/test-language.sh: the voice language alone, with no window, no microphone and no other part of the
// app. scripts/test-app.sh runs the same tests inside AppTests.swift.

@main
@MainActor
struct VoiceLanguageMain {
    static func main() async {
        let failed = await voiceLanguageTests()
        print(failed == 0 ? "ok" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }
}
