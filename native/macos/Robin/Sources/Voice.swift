import AVFoundation

/// Robin's voice, for lesson explanations: robind sends `speak{id,text}` and `speak_stop`, the app answers
/// `spoke{id,ok}` when an utterance was said (ok) or was stopped or cancelled before its end (not ok). One queue, in the
/// order robind sent. The microphone stays on: while this plays, and for 400 ms after, every transcript the app sends
/// carries `speaking: true` (Daemon.setSpeaking), so robind can tell Robin's own voice from the user's.
@MainActor
final class Voice: NSObject, AVSpeechSynthesizerDelegate {
    private let daemon: Daemon
    private let synth = AVSpeechSynthesizer()
    private let voice: AVSpeechSynthesisVoice?
    /// Test audio runs (--audio-file) say nothing aloud: every utterance counts as said at once.
    private let silent: Bool
    /// Said or waiting, in order. An id leaves when it is reported to robind.
    private var queue: [(id: String, utterance: AVSpeechUtterance)] = []

    init(daemon: Daemon, silent: Bool) {
        self.daemon = daemon
        self.silent = silent
        self.voice = Voice.bestVoice()
        super.init()
        synth.delegate = self
    }

    /// A premium or enhanced English voice when one is installed (the system language's first), else the system's
    /// voice for that language.
    private static func bestVoice() -> AVSpeechSynthesisVoice? {
        let current = AVSpeechSynthesisVoice.currentLanguageCode()
        let lang = current.hasPrefix("en") ? current : "en-US"
        let rank: (AVSpeechSynthesisVoice) -> Int = { v in
            (v.quality == .premium ? 2 : 0) + (v.language == lang ? 1 : 0)
        }
        let good = AVSpeechSynthesisVoice.speechVoices().filter {
            $0.language.hasPrefix("en") && ($0.quality == .premium || $0.quality == .enhanced)
        }
        return good.max { rank($0) < rank($1) } ?? AVSpeechSynthesisVoice(language: lang)
    }

    func speak(id: String, text: String) {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if silent || t.isEmpty { log("speak \(id) skipped"); return reply(id, true) }
        let u = AVSpeechUtterance(string: t)
        u.voice = voice
        queue.append((id, u))
        log("speak \(id) chars=\(t.count)")
        synth.speak(u)
    }

    /// Stops at once. The utterance being said and every one waiting are reported as not said.
    func stop() {
        guard !queue.isEmpty else { return }
        let ids = queue.map(\.id)
        queue = []
        synth.stopSpeaking(at: .immediate)
        daemon.setSpeaking(false)
        log("speak_stop \(ids.count)")
        for id in ids { reply(id, false) }
    }

    private func reply(_ id: String, _ ok: Bool) {
        daemon.send(["type": "spoke", "id": id, "ok": ok])
    }

    private func started(_ key: ObjectIdentifier) {
        if queue.contains(where: { ObjectIdentifier($0.utterance) == key }) { daemon.setSpeaking(true) }
    }

    /// An utterance that stop() already reported is not in the queue any more.
    private func ended(_ key: ObjectIdentifier, ok: Bool) {
        guard let i = queue.firstIndex(where: { ObjectIdentifier($0.utterance) == key }) else { return }
        let id = queue.remove(at: i).id
        if queue.isEmpty { daemon.setSpeaking(false) }
        reply(id, ok)
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didStart u: AVSpeechUtterance) {
        let key = ObjectIdentifier(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.started(key) } }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish u: AVSpeechUtterance) {
        let key = ObjectIdentifier(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.ended(key, ok: true) } }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel u: AVSpeechUtterance) {
        let key = ObjectIdentifier(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.ended(key, ok: false) } }
    }
}
