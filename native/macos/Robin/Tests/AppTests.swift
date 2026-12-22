import Foundation

/// Checks of the app's logic without its windows, microphone or daemon. Run: scripts/test-app.sh
@main
struct AppTests {
    nonisolated(unsafe) static var failed = 0

    static func check(_ ok: Bool, _ what: String) {
        print(ok ? "ok    \(what)" : "FAIL  \(what)")
        if !ok { failed += 1 }
    }

    @MainActor static func main() async {
        steadySoundDoesNotHideTheEndOfSpeech()
        gapsInSpeechStaySpeech()
        await finalWithoutQuietClosesTheUtterance()
        pausedWordsAreNotJoinedToLaterOnes()
        bannerOnScreenIsReportedOnce()
        print(failed == 0 ? "all passed" : "\(failed) failed")
        exit(failed == 0 ? 0 : 1)
    }

    /// Feeds 20 ms frames of one level at 16 kHz. Returns the time after the last one.
    private static func feed(_ t: EnergyTracker, _ level: Float, seconds: Double, from: Double) -> Double {
        let frame = [Float](repeating: level, count: 320)
        var now = from
        for _ in 0..<Int(seconds * 50) {
            now += 20
            t.feed(frame, count: 320, rate: 16_000, arrivalMs: now)
        }
        return now
    }

    static func steadySoundDoesNotHideTheEndOfSpeech() {
        let t = EnergyTracker()
        var now = feed(t, 0.03, seconds: 10, from: 0)       // music at twice the lowest threshold
        now = feed(t, 0.15, seconds: 2, from: now)          // a command over it
        let spoken = now
        _ = feed(t, 0.03, seconds: 0.5, from: now)
        check(t.speechEndMs == spoken, "speech over a steady sound ends when the speech ends")
    }

    static func gapsInSpeechStaySpeech() {
        let t = EnergyTracker()
        var now = 0.0
        for _ in 0..<200 {                                  // a minute of talk: syllables with short dips
            now = feed(t, 0.08, seconds: 0.24, from: now)
            now = feed(t, 0.004, seconds: 0.06, from: now)
        }
        now = feed(t, 0.03, seconds: 0.24, from: now)       // the last word, said more softly
        check(t.speechEndMs == nil, "a long talk does not make softer words count as quiet")
    }

    /// Ears with the text of every transcript message it sends.
    private final class Heard: @unchecked Sendable { var texts: [String] = [] }
    private static func ears() -> (Ears, Heard) {
        let d = Daemon(), h = Heard()
        d.onTranscriptSent = { h.texts.append($0) }
        return (Ears(daemon: d, audioFile: nil), h)
    }

    static func finalWithoutQuietClosesTheUtterance() async {
        let (e, h) = ears()
        e.handle("Robin open Mail", final: true)            // no speech end: the room is loud
        try? await Task.sleep(for: .milliseconds(1000))
        e.handle("please", final: true)                     // still talking
        try? await Task.sleep(for: .milliseconds(1000))
        check(h.texts == ["Robin open Mail", "Robin open Mail please"], "new words within 1.5 s keep the utterance open")
        try? await Task.sleep(for: .milliseconds(1000))
        e.handle("lovely weather", final: false)
        check(h.texts.last == "lovely weather" && h.texts.count == 4, "a final with nothing after it closes the utterance")
    }

    static func pausedWordsAreNotJoinedToLaterOnes() {
        let (e, h) = ears()
        e.handle("Robin quit Mail", final: true)
        e.setPaused(true)
        e.handle("now", final: true)                        // the recogniser finishes what it had
        e.setPaused(false)
        e.handle("lovely weather", final: false)
        check(h.texts == ["Robin quit Mail", "lovely weather"], "words from before a pause are gone after it")
    }

    @MainActor static func bannerOnScreenIsReportedOnce() {
        let w = NotificationWatcher(daemon: Daemon())
        let b = [Banner(app: "Calendar", title: "Standup", body: "")]
        var sent = 0
        for minute in 0...25 { sent += w.fresh(b, now: Double(minute) * 60_000).count }
        check(sent == 1, "a banner that stays on screen is new once")
        check(w.fresh(b, now: 36 * 60_000).count == 1, "the same banner 11 minutes after it went is new")
    }
}
