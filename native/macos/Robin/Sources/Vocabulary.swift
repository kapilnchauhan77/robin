import Foundation
import Speech

/// Names the recogniser should expect: "Robin", installed apps and common sites.
enum Vocabulary {
    static let sites = ["Excalidraw", "Canva", "Miro", "tldraw", "Linear", "YouTube", "Gmail", "Google Docs",
                        "GitHub", "Perplexity", "Gemini", "Trello", "Google Slides"]

    /// The phrases with the name that bias the recogniser. English as before. contextualStrings carries no weights.
    /// Phrases with the name measurably help: with them the recogniser wrote "Robyn" and "could/quick/quiz" for "quit" far
    /// less often (6 voices, 10 commands each).
    static let englishPhrases = ["Robin", "Hey Robin", "Okay Robin", "Robin, open", "Robin, quit", "Robin, launch", "Robin, close",
                   "Robin, summarise my unread mail", "unread mail", "unread email", "Robin, create an issue",
                   "create an issue", "issue titled", "my Robin repo", "teaching mode", "teach me",
                   "Robin, start teaching mode", "Robin, teach me", "quiz me on", "mock interview",
                   // Drawing: with these, 41 of 54 spoken orders came out right in six voices, 34 without.
                   "Robin, point at", "Robin, point at the", "Robin, point to", "Robin, point to the",
                   "Robin, highlight", "Robin, highlight the", "Robin, circle the", "Robin, where is the",
                   "Robin, start a diagram", "Robin, start drawing", "Robin, stop drawing",
                   // The router's names for a place: the dot, Codex, "here".
                   "Robin, ask my dot", "ask my dot to", "tell my dot to", "Robin, ask Codex", "ask Codex to", "do it here",
                   "every Monday", "every morning", "every night", "keep an eye on", "whenever"]

    /// The same for a language of the table: the name, and the name with each word of stop, no, wait, go on and the opening
    /// of an app. Never the yes words: leaning the recogniser towards "Robin, ja" would only make a false yes likelier, and
    /// robind alone decides what counts as one. The English phrases are not in it: they would only be heard in place of the
    /// words of the language.
    static func phrases(for language: Tongue?) -> [String] {
        guard let t = language else { return englishPhrases }
        let name = t.displayName
        let sep = t.spaced ? ", " : "\u{3001}"
        var out = ["Robin", name]
        for w in t.stop + t.no + t.wait + t.goOn { out.append(name + sep + w) }
        for pattern in t.open {
            let parts = pattern.components(separatedBy: "{}")
            let before = parts[0].trimmingCharacters(in: .whitespaces)
            let after = (parts.count > 1 ? parts[1] : "").trimmingCharacters(in: .whitespaces)
            if !before.isEmpty { out.append(name + sep + before) }
            if !after.isEmpty { out.append(after) }
        }
        return out
    }

    /// The scan of this Mac, for the recogniser that starts.
    static func words(language: Tongue? = nil) -> [String] {
        let fm = FileManager.default
        var dirs = ["/Applications", "/System/Applications", "/System/Applications/Utilities",
                    NSHomeDirectory() + "/Applications"]
        for s in (try? fm.contentsOfDirectory(atPath: "/Applications")) ?? [] where !s.hasSuffix(".app") {
            dirs.append("/Applications/" + s)
        }
        var apps: [String] = []
        for d in dirs {
            for n in (try? fm.contentsOfDirectory(atPath: d)) ?? [] where n.hasSuffix(".app") { apps.append(String(n.dropLast(4))) }
        }
        // People, organisations and projects from the history graph (docs/HISTORY.md), best connected first, so
        // "what do you know about Openprovider" is not heard as "provider". Read when the recogniser starts.
        return compose(language: language, apps: apps, people: historyNames(limit: 120))
    }

    /// The phrases, then the apps in the order of the scan, then the people, then the sites, each name once whatever its
    /// case. At most `cap` of them: the phrases and the sites stay, and the cut falls on the end of the apps and the people.
    /// A site that is also an installed app is one entry, the site's, so it cannot be cut with the apps.
    static func compose(language: Tongue?, apps: [String], people: [String], cap: Int = 300) -> [String] {
        var seen: Set<String> = []
        func fresh(_ n: String) -> Bool { seen.insert(n.lowercased()).inserted }
        let head = phrases(for: language).filter { fresh($0) }
        let tail = sites.filter { fresh($0) }
        // The middle is what is left of the apps and the people: names the head or the tail holds are not repeated.
        var middle: [String] = []
        for n in apps + people where fresh(n) { middle.append(n) }
        return head + middle.prefix(max(0, cap - head.count - tail.count)) + tail
    }

    /// Names of Person, Organisation and Project entities in ~/Robin/history/graph.json, most relations first.
    static func historyNames(limit: Int) -> [String] {
        let path = NSHomeDirectory() + "/Robin/history/graph.json"
        guard let data = FileManager.default.contents(atPath: path),
              let g = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let ents = g["entities"] as? [[String: Any]] else { return [] }
        var degree: [String: Int] = [:]
        for r in (g["relations"] as? [[String: Any]]) ?? [] {
            for k in ["source_id", "target_id"] { if let id = r[k] as? String { degree[id, default: 0] += 1 } }
        }
        let kinds: Set<String> = ["Person", "Organisation", "Project"]
        let picked = ents.compactMap { e -> (String, Int)? in
            guard let t = e["type"] as? String, kinds.contains(t), let n = e["name"] as? String,
                  (2...40).contains(n.count), !n.contains("@") else { return nil }
            return (n, degree[(e["id"] as? String) ?? ""] ?? 0)
        }
        return picked.sorted { $0.1 != $1.1 ? $0.1 > $1.1 : $0.0 < $1.0 }.prefix(limit).map { $0.0 }
    }

    @available(macOS 26, *)
    static func context(language: Tongue? = nil) -> AnalysisContext {
        let c = AnalysisContext()
        let w = words(language: language)
        c.contextualStrings = [.general: w]
        log("vocabulary: \(w.count) words")
        return c
    }
}
