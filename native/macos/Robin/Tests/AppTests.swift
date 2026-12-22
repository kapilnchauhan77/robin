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
        await beatDoesNotKeepTheUtteranceOpen()
        pausedWordsAreNotJoinedToLaterOnes()
        bannerOnScreenIsReportedOnce()
        repeatedBannersAreStillReported()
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

    /// Music with a beat: 250 ms louder, 250 ms softer. The recogniser's final comes at any point of the beat.
    static func beatDoesNotKeepTheUtteranceOpen() async {
        let all = (0..<20).map { _ in ears() }
        let frames = [Float(0.06), 0.025].map { [Float](repeating: $0, count: 320) }
        func beat(_ i: Int, _ n: Int, _ t: Double) {        // 20 ms frame n, each Ears 25 ms further into the beat
            let frame = frames[(n * 20 + i * 25) % 500 < 250 ? 0 : 1]
            all[i].0.hear(frame, count: 320, rate: 16_000, arrivalMs: t)
        }
        let start = nowMs()
        for i in all.indices { for n in 0..<500 { beat(i, n, start - Double(500 - n) * 20) } }
        var n = 500
        func play(until end: Double) async {
            while nowMs() < end {
                while start + Double(n - 500) * 20 <= nowMs() { for i in all.indices { beat(i, n, start + Double(n - 500) * 20) }; n += 1 }
                try? await Task.sleep(for: .milliseconds(5))
            }
        }
        await play(until: nowMs() + 100)
        for (e, _) in all { e.handle("Robin quit Mail", final: true) }
        await play(until: nowMs() + 2500)
        for (e, _) in all { e.handle("lovely weather", final: false) }
        let closed = all.filter { $0.1.texts.last == "lovely weather" }.count
        check(closed == all.count, "a final over music with a beat closes the utterance (\(closed) of \(all.count))")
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
        _ = w.fresh([], now: 25 * 60_000 + 2000)
        check(w.fresh(b, now: 36 * 60_000).count == 1, "the same banner 11 minutes after it went is new")
    }

    /// Previews hidden: a message every 5 minutes for 2 hours, each on screen for three polls, all with the same text.
    @MainActor static func repeatedBannersAreStillReported() {
        let w = NotificationWatcher(daemon: Daemon())
        let b = [Banner(app: "Messages", title: "Message", body: "")]
        var sent = 0
        for i in 0..<24 {
            for poll in 0..<4 { sent += w.fresh(poll < 3 ? b : [], now: Double(i) * 300_000 + Double(poll) * 2000).count }
        }
        check(sent == 12, "banners with the same text are reported again after 10 minutes (\(sent))")
    }
}
