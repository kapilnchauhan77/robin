import Foundation

/// One language of `tongues.json`, the table robind compiles in and `scripts/build.sh` copies into the app
/// (docs/PROTOCOL.md, "Voice language"). The app only reads it: which languages the picker offers, which words the
/// recogniser should expect and which phrases the Status tab shows. What counts as a yes is robind's alone.
struct Tongue: Equatable, Sendable {
    var code: String
    var locales: [String]
    var englishName: String
    var ownName: String
    var spaced: Bool
    var names: [String]
    var sayYes: String
    var stop: [String]
    var no: [String]
    var wait: [String]
    var goOn: [String]
    var open: [String]
    /// A native speaker has read every row. Only then is the language offered.
    var checked: Bool

    /// The locale the recogniser runs in.
    var locale: String { locales[0] }
}

struct Tongues: Sendable {
    /// The order of the picker.
    static let order = ["de", "es", "fr", "it", "pt", "ja", "ko", "zh", "hi"]

    let all: [String: Tongue]
    init(all: [String: Tongue] = [:]) { self.all = all }

    /// The table, or none at all when anything in it is wrong: robind refuses the whole file on a fault too, and then knows
    /// no language.
    static func parse(_ data: Data) -> Tongues {
        guard let root = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              root["version"] as? Int == 1, let langs = root["languages"] as? [String: [String: Any]] else { return Tongues() }
        var out: [String: Tongue] = [:]
        for (code, l) in langs {
            func list(_ k: String) -> [String]? { l[k] as? [String] }
            guard let locales = list("locales"), !locales.isEmpty, let names = list("names"), !names.isEmpty,
                  let stop = list("stop"), let no = list("no"), let wait = list("wait"), let goOn = list("go_on"),
                  let open = list("open"), let checked = l["checked"] as? Bool,
                  let en = l["english_name"] as? String, let own = l["own_name"] as? String else { return Tongues() }
            out[code] = Tongue(code: code, locales: locales, englishName: en, ownName: own, spaced: l["spaced"] as? Bool ?? true,
                               names: names, sayYes: l["say_yes"] as? String ?? "", stop: stop, no: no, wait: wait, goOn: goOn,
                               open: open, checked: checked)
        }
        return Tongues(all: out)
    }

    static func load(at url: URL?) -> Tongues {
        guard let url, let data = try? Data(contentsOf: url) else { return Tongues() }
        return parse(data)
    }

    /// The copy inside the app. `ROBIN_TONGUES` points at another file, for tests and pictures.
    static func shared(_ env: [String: String] = ProcessInfo.processInfo.environment, bundle: Bundle = .main) -> Tongues {
        if let p = env["ROBIN_TONGUES"], !p.isEmpty { return load(at: URL(fileURLWithPath: p)) }
        return load(at: bundle.url(forResource: "tongues", withExtension: "json"))
    }

    /// The languages Robin offers: the checked ones, in the order of the picker.
    var offered: [Tongue] {
        let known = Tongues.order.compactMap { all[$0] }
        let rest = all.values.filter { !Tongues.order.contains($0.code) }.sorted { $0.code < $1.code }
        return (known + rest).filter(\.checked)
    }

    /// The offered language that has this locale (`de-DE`, `de_DE`, any case). nil: not offered, or not in the table.
    func offered(locale: String) -> Tongue? {
        let l = Tongues.canonical(locale)
        return offered.first { $0.locales.contains { Tongues.canonical($0) == l } }
    }

    /// The offered language that has this base (`de`).
    func offered(base: String?) -> Tongue? {
        guard let base, !base.isEmpty else { return nil }
        return offered.first { $0.code == Tongues.base(base) }
    }

    /// Any language of the table, checked or not.
    func known(locale: String) -> Tongue? {
        let l = Tongues.canonical(locale)
        return all.values.first { $0.locales.contains { Tongues.canonical($0) == l } }
    }

    static func canonical(_ locale: String) -> String { locale.replacingOccurrences(of: "_", with: "-").lowercased() }
    static func base(_ locale: String) -> String { canonical(locale).split(separator: "-").first.map(String.init) ?? "" }
    static func isEnglish(_ locale: String) -> Bool { base(locale) == "en" }
}

/// What the setting means. `system` is the Mac's language when its table is checked, English otherwise; a locale that
/// is not offered counts as English too (robind reports it as a problem of the key).
enum Wanted: Equatable, Sendable {
    case english
    case englishLocale(EnglishVoiceLocale)
    case language(Tongue)

    var target: (locale: String, name: String)? {
        switch self {
        case .english: nil
        case .englishLocale(let english): (english.rawValue, english.title)
        case .language(let tongue): (tongue.locale, tongue.englishName)
        }
    }
}

enum EnglishVoiceLocale: String, CaseIterable, Sendable {
    case us = "en-US"
    case uk = "en-GB"

    init?(locale: String) {
        let canonical = Tongues.canonical(locale)
        guard let match = Self.allCases.first(where: { Tongues.canonical($0.rawValue) == canonical }) else { return nil }
        self = match
    }

    var title: String {
        switch self {
        case .us: "English (US)"
        case .uk: "English (UK)"
        }
    }
}

/// An optional capability. Malformed announcements must not hide the rest of Settings.
struct EnglishVoiceLocales: Decodable, Equatable, Sendable {
    let values: Set<EnglishVoiceLocale>

    init(from decoder: Decoder) throws {
        let locales = (try? decoder.singleValueContainer().decode([String].self)) ?? []
        values = Set(locales.compactMap(EnglishVoiceLocale.init(locale:)))
    }
}

struct VoiceLanguageChoice: Equatable, Sendable {
    var wanted: Wanted
    /// Why the setting is not what it says, for the row. nil: nothing to say.
    var note: Note?

    enum Note: Equatable, Sendable {
        /// `system` on a Mac whose language has no checked table.
        case systemUnknown(String)
        /// A locale or a code that is not offered (unchecked, or not in the table at all).
        case notOffered(String)
    }

    /// `selected`: the value of `voice_language`: nil, `system` or a locale. `systemLanguage`: the Mac's language code.
    static func resolve(selected: String?, tongues: Tongues, systemLanguage: String?,
                        englishLocales: Set<EnglishVoiceLocale> = []) -> VoiceLanguageChoice {
        guard let selected, !selected.isEmpty else { return .init(wanted: .english, note: nil) }
        if selected == "system" {
            if let t = tongues.offered(base: systemLanguage) { return .init(wanted: .language(t), note: nil) }
            // English is the system language: nothing to say.
            if systemLanguage.map(Tongues.isEnglish) ?? true { return .init(wanted: .english, note: nil) }
            return .init(wanted: .english, note: .systemUnknown(systemLanguage ?? ""))
        }
        if let english = EnglishVoiceLocale(locale: selected), englishLocales.contains(english) {
            return .init(wanted: .englishLocale(english), note: nil)
        }
        if let t = tongues.offered(locale: selected) { return .init(wanted: .language(t), note: nil) }
        return .init(wanted: .english, note: .notOffered(selected))
    }
}

extension Tongue {
    /// The first name of Robin in this language, with a capital where the script has one.
    var displayName: String { names[0].prefix(1).uppercased() + names[0].dropFirst() }

    /// What the Status tab shows to say, with the name: the opening of an app and a stop, in the words of the table.
    func sayThis(app: String = "Calculator") -> [String] {
        let name = displayName
        let sep = spaced ? ", " : "、"
        var out: [String] = []
        if let o = open.first { out.append(name + sep + o.replacingOccurrences(of: "{}", with: app)) }
        if let s = stop.first { out.append(name + sep + s) }
        return out
    }
}

extension Tongues {
    /// The English name of a language, from a code or a locale: `de-DE` is "German".
    static func name(of code: String) -> String { Locale(identifier: "en").localizedString(forLanguageCode: base(code)) ?? code }
}
