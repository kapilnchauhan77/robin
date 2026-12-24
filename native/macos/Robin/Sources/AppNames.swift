import AppKit

/// An app can have three names: that of its file ("iTerm"), the one it shows, and the one macOS gives it while it runs
/// ("iTerm2"). A line in rules.md can have any of them, and robind compares it with the one name that it gets from here.
struct AppNames: Equatable, Sendable {
    /// The one macOS gives it while it runs.
    var name: String
    /// That of its file. Empty: it has none.
    var file = ""
    var others: [String] = []

    var all: [String] { [name, file] + others }
}

extension AppNames {
    /// The app at `u`, in the user's language.
    init(at u: URL) {
        file = plainName(u.deletingPathExtension().lastPathComponent)
        name = file
        guard let b = Bundle(url: u) else { return }
        let languages = Locale.preferredLanguages.map { Locale.Language(identifier: $0) }
        let keys = ["CFBundleDisplayName", "CFBundleName"], raw = keys.compactMap { b.infoDictionary?[$0] as? String }
        // Not `localizedInfoDictionary`: that one follows the languages of Robin, which has English only.
        let shown = keys.map { ($0, b.localizedString(forKey: $0, value: b.infoDictionary?[$0] as? String, table: "InfoPlist", localizations: languages)) }
            // The key itself: the app has no such name.
            .filter { $0.1 != $0.0 }.map(\.1)
        others = (shown + raw).map(plainName).filter { !$0.isEmpty }
        name = others.first ?? file
    }

    init(_ a: NSRunningApplication) {
        if let u = a.bundleURL { self.init(at: u) } else { self.init(name: "") }
        others.append(name)
        name = plainName(a.localizedName ?? "")
    }

    /// The line of the list that has one of these names, as it stands there.
    func entry(in list: [String]) -> String? { list.first { line in all.contains { !$0.isEmpty && sameName($0, line) } } }

    /// What robind gets as the name of this app. The name it runs with, unless rules.md has it under another one: then that
    /// one, so the line counts.
    func forRobind(_ r: SettingsState.Rules?) -> String {
        guard let r else { return name }
        if let e = entry(in: r.ignoreApps) { return e }
        let apps = (r.never + r.askFirst).compactMap(\.app)
        if apps.contains(where: { $0.lowercased() == name.lowercased() }) { return name }
        // Not `others`: robind knows some apps by the name they run with, and only the file's name was ever offered for a rule.
        return AppNames(name: name, file: file).entry(in: apps) ?? name
    }
}
