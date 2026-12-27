import AppKit

/// An app can have three names: that of its file ("iTerm"), the one it shows, and the one macOS gives it while it runs
/// ("iTerm2"). A line in rules.md can have any of them, so robind gets them all.
struct AppNames: Equatable, Sendable {
    /// The one macOS gives it while it runs.
    var name: String
    /// That of its file. Empty: it has none.
    var file = ""
    var others: [String] = []
    /// The app's bundle ID, as apps.md names it. Empty: it has none.
    var bundleID = ""

    /// Each name once, the one it runs with first.
    var all: [String] { ([name, file] + others).reduce(into: []) { if !$1.isEmpty && !$0.contains($1) { $0.append($1) } } }
}

extension AppNames {
    /// The app at `u`, in the user's language.
    init(at u: URL) {
        file = plainName(u.deletingPathExtension().lastPathComponent)
        name = file
        guard let b = Bundle(url: u) else { return }
        bundleID = b.bundleIdentifier ?? ""
        let keys = ["CFBundleDisplayName", "CFBundleName"], raw = keys.compactMap { b.infoDictionary?[$0] as? String }
        let shown = Self.localizedNames(in: b, keys: keys, preferences: Locale.preferredLanguages)
        others = (shown + raw).map(plainName).filter { !$0.isEmpty }
        name = others.first ?? file
    }

    static func localizedNames(in bundle: Bundle, keys: [String], preferences: [String], useLegacyLookup: Bool = false) -> [String] {
        let chosen: Bundle?
        if #available(macOS 15.4, *), !useLegacyLookup {
            let languages = preferences.map { Locale.Language(identifier: $0) }
            return keys.compactMap { key in
                let value = bundle.localizedString(forKey: key, value: bundle.infoDictionary?[key] as? String,
                                                   table: "InfoPlist", localizations: languages)
                return value == key ? nil : value
            }
        }
        // Look up the selected localization in the other app, independently of Robin's own bundle.
        let preferred = Bundle.preferredLocalizations(from: bundle.localizations, forPreferences: preferences)
        chosen = preferred.lazy.compactMap { language in
            bundle.url(forResource: language, withExtension: "lproj").flatMap(Bundle.init(url:))
        }.first
        return keys.compactMap { key in
            let fallback = bundle.infoDictionary?[key] as? String
            let value = chosen?.localizedString(forKey: key, value: fallback, table: "InfoPlist") ?? fallback
            return value == key ? nil : value
        }
    }

    init(_ a: NSRunningApplication) {
        if let u = a.bundleURL { self.init(at: u) } else { self.init(name: "") }
        others.append(name)
        name = plainName(a.localizedName ?? "")
    }

    /// The line of the list that has one of these names, as it stands there.
    func entry(in list: [String]) -> String? { list.first { line in all.contains { sameName($0, line) } } }
}
