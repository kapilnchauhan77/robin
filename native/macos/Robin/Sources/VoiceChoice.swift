import Foundation

/// An installed voice, as far as the choice of one needs it.
struct VoiceInfo: Equatable, Sendable {
    enum Quality: Int, Sendable { case basic, enhanced, premium }
    var id: String
    var name: String
    var language: String
    var quality: Quality
}

/// Which voice says a sentence of a language other than English (PK8 5.4, 8). Pure: the voices come in as a list.
enum VoiceChoice {
    /// The picked voice when it speaks the language, else the best one for the exact region (`de-AT` for `de-AT`), else the
    /// best for the language. nil: no voice for it, and Robin shows the text and reads nothing.
    static func pick(chosen: String?, lang: String, voices: [VoiceInfo]) -> VoiceInfo? {
        let base = Tongues.base(lang)
        if let chosen, let v = voices.first(where: { $0.id == chosen }), Tongues.base(v.language) == base { return v }
        let ofLanguage = voices.filter { Tongues.base($0.language) == base }
        let exact = ofLanguage.filter { Tongues.canonical($0.language) == Tongues.canonical(lang) }
        let pool = exact.isEmpty ? ofLanguage : exact
        return pool.max { a, b in a.quality.rawValue != b.quality.rawValue ? a.quality.rawValue < b.quality.rawValue : a.id > b.id }
    }

    /// Does the picked voice speak this language? A fixed English sentence never takes a voice of another language.
    static func fits(chosen: String?, base: String, voices: [VoiceInfo]) -> Bool {
        guard let chosen, let v = voices.first(where: { $0.id == chosen }) else { return false }
        return Tongues.base(v.language) == base
    }
}
