import AVFoundation

/// Robin's voice, for lesson explanations: robind sends `speak{id,text}` and `speak_stop`, the app answers
/// `spoke{id,ok}` when an utterance was said (ok) or was stopped or cancelled before its end (not ok). One queue, in the
/// order robind sent. The microphone stays on: while this plays, and for 1500 ms after, every transcript the app sends
/// carries `speaking: true` (Daemon.setSpeaking), so robind can tell Robin's own voice from the user's.
@MainActor
final class Voice: NSObject, AVSpeechSynthesizerDelegate {
    private let daemon: Daemon
    private let synth: AVSpeechSynthesizer
    /// The identifier of the voice picked in Settings. nil: the best installed one.
    var chosen: String?
    /// Test audio runs (--audio-file) say nothing aloud: every utterance counts as said at once.
    private let silent: Bool
    /// Said or waiting, in order. An id leaves when it is reported to robind. A sample has none.
    private var queue: [(id: String?, utterance: AVSpeechUtterance)] = []
    /// The one the synthesizer has. It gets the next one after it ended this one: a stop takes all that it was given.
    private var given: AVSpeechUtterance?
    /// What the user closed: never said, also when its `speak` comes later.
    private var closed: Set<String> = []
    /// Answers closed whole: what robind says of them later still (`an.l7.2`, the rest of an answer whose first sentence
    /// went ahead) is never said either.
    private var closedAnswers: Set<String> = []

    /// The voice for a sentence. The tests bring their own list of voices.
    private let voiceFor: (String?, String?) -> AVSpeechSynthesisVoice?

    /// `synth`: the tests bring one that makes no sound.
    init(daemon: Daemon, silent: Bool, synth: AVSpeechSynthesizer = AVSpeechSynthesizer(),
         voiceFor: @escaping (String?, String?) -> AVSpeechSynthesisVoice? = { Voice.voice($0, lang: $1) }) {
        self.voiceFor = voiceFor
        self.daemon = daemon
        self.silent = silent
        self.synth = synth
        super.init()
        synth.delegate = self
    }

    /// The voice for one sentence, looked up each time: voices are installed and removed while Robin runs. One that is gone
    /// gives way to the best installed one. `lang`: the language of the sentence (`de-DE`). nil, or English: one of Robin's
    /// own English sentences, which keeps an English voice whatever voice is picked.
    nonisolated static func voice(_ identifier: String?, lang: String? = nil) -> AVSpeechSynthesisVoice? {
        if let lang, !Tongues.isEnglish(lang) {
            let all = AVSpeechSynthesisVoice.speechVoices().map(VoiceInfo.init)
            return VoiceChoice.pick(chosen: identifier, lang: lang, voices: all).flatMap { AVSpeechSynthesisVoice(identifier: $0.id) }
        }
        if let v = identifier.flatMap({ AVSpeechSynthesisVoice(identifier: $0) }), v.language.hasPrefix("en") { return v }
        return bestVoice()
    }

    /// A premium or enhanced English voice when one is installed (the system language's first), else the system's
    /// voice for that language.
    private nonisolated static func bestVoice() -> AVSpeechSynthesisVoice? {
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

    /// `lang`: the language of the text when it is not English (the `lang` of `speak`).
    func speak(id: String, text: String, lang: String? = nil) {
        if closed.contains(id) || closedAnswers.contains(where: { id.hasPrefix($0) }) { log("speak \(id) dropped (closed by the user)"); return reply(id, false) }
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if silent || t.isEmpty { log("speak \(id) skipped"); return reply(id, true) }
        // No voice for the language: the text is on the card, and Robin does not read it in another one.
        if let lang, !Tongues.isEnglish(lang), voiceFor(chosen, lang) == nil { log("speak \(id) skipped (no voice for the language)"); return reply(id, true) }
        log("speak \(id) chars=\(t.count)")
        say(id, t, lang: lang)
    }

    /// "Play sample" in Settings. Also with answers set to silent: the user asked for this one.
    func playSample(_ text: String) {
        if silent { return }
        // One sample at a time: this one takes the place of the one before it, said or waiting.
        let old = queue.filter { $0.id == nil }.map(\.utterance)
        queue.removeAll { $0.id == nil }
        if old.contains(where: { $0 === given }) { synth.stopSpeaking(at: .immediate) }
        say(nil, text)
    }

    private func say(_ id: String?, _ text: String, lang: String? = nil) {
        let u = AVSpeechUtterance(string: text)
        u.voice = voiceFor(chosen, lang)
        queue.append((id, u))
        next()
    }

    /// The user closed answer `id`: neither it nor the news of a job that it started is said any more.
    func close(answer id: String) {
        close("an.\(id)")
        close("jb.\(id)")
        // The first sentence of an answer is `an.<id>`. The rest comes as `an.<id>.2` once the answer is whole: waiting or still to come.
        let rest = "an.\(id)."
        closedAnswers.insert(rest)
        for item in queue { if let queued = item.id, queued.hasPrefix(rest) { close(queued) } }
    }

    /// The user closed what `id` says: it stops at once, or is never said. The others are still said in full.
    func close(_ id: String) {
        closed.insert(id)
        guard let i = queue.firstIndex(where: { $0.id == id }) else { return }
        if queue.remove(at: i).utterance === given { synth.stopSpeaking(at: .immediate) }
        log("speak \(id) closed")
        reply(id, false)
    }

    /// A new robind knows nothing of what the old one queued, and counts its questions from 1 again.
    func newDaemon() {
        stop()
        closed = []
        closedAnswers = []
    }

    private func next() {
        guard given == nil else { return }
        given = queue.first?.utterance
        if let given { synth.speak(given) } else { daemon.setSpeaking(false) }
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

    private func reply(_ id: String?, _ ok: Bool) {
        guard let id else { return }
        daemon.send(["type": "spoke", "id": id, "ok": ok])
    }

    /// Matched by the utterance object itself: the callback holds it, so a finished utterance's address is never a
    /// new one's. One that stop() or close() already reported is not in the queue any more. The synthesizer ignores a stop
    /// that comes before it started, so such a one is stopped here, before its first sound.
    private func started(_ u: AVSpeechUtterance) {
        if queue.contains(where: { $0.utterance === u }) { daemon.setSpeaking(true) } else { synth.stopSpeaking(at: .immediate) }
    }

    private func ended(_ u: AVSpeechUtterance, ok: Bool) {
        if given === u { given = nil }
        let i = queue.firstIndex { $0.utterance === u }
        let id = i.flatMap { queue.remove(at: $0).id }
        next()
        reply(id, ok)
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didStart u: AVSpeechUtterance) {
        let box = UtteranceBox(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.started(box.u) } }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish u: AVSpeechUtterance) {
        let box = UtteranceBox(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.ended(box.u, ok: true) } }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel u: AVSpeechUtterance) {
        let box = UtteranceBox(u)
        DispatchQueue.main.async { MainActor.assumeIsolated { self.ended(box.u, ok: false) } }
    }
}

/// A strong reference to an utterance, handed from the synthesizer's callback to the main actor (only read there).
private final class UtteranceBox: @unchecked Sendable {
    let u: AVSpeechUtterance
    init(_ u: AVSpeechUtterance) { self.u = u }
}

extension VoiceInfo {
    init(_ v: AVSpeechSynthesisVoice) {
        self.init(id: v.identifier, name: v.name, language: v.language,
                  quality: v.quality == .premium ? .premium : v.quality == .enhanced ? .enhanced : .basic)
    }
}
