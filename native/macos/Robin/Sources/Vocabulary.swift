import Foundation
import Speech

/// Names the recogniser should expect: "Robin", installed apps and common sites.
enum Vocabulary {
    static let sites = ["Excalidraw", "Canva", "Miro", "tldraw", "Linear", "YouTube", "Gmail", "Google Docs",
                        "GitHub", "Perplexity", "Gemini", "Trello", "Google Slides"]

    static func words() -> [String] {
        let fm = FileManager.default
        var dirs = ["/Applications", "/System/Applications", "/System/Applications/Utilities",
                    NSHomeDirectory() + "/Applications"]
        for s in (try? fm.contentsOfDirectory(atPath: "/Applications")) ?? [] where !s.hasSuffix(".app") {
            dirs.append("/Applications/" + s)
        }
        // contextualStrings carries no weights. Phrases with the name measurably help: with them the recogniser wrote
        // "Robyn" and "could/quick/quiz" for "quit" far less often (6 voices, 10 commands each).
        var out = ["Robin", "Hey Robin", "Okay Robin", "Robin, open", "Robin, quit", "Robin, launch", "Robin, close",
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
        var seen: Set<String> = ["robin"]
        for d in dirs {
            for n in (try? fm.contentsOfDirectory(atPath: d)) ?? [] where n.hasSuffix(".app") {
                let name = String(n.dropLast(4))
                if seen.insert(name.lowercased()).inserted { out.append(name) }
            }
        }
        // People, organisations and projects from the history graph (docs/HISTORY.md), best connected first, so
        // "what do you know about Openprovider" is not heard as "provider". Read when the recogniser starts.
        for n in historyNames(limit: 120) where seen.insert(n.lowercased()).inserted { out.append(n) }
        for s in sites where seen.insert(s.lowercased()).inserted { out.append(s) }
        // Sites come last in the scan order, so reserve their slots when capping.
        let cap = 300
        if out.count <= cap { return out }
        let tail = Array(out.suffix(sites.count))
        return Array(out.prefix(cap - tail.count)) + tail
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

    static func context() -> AnalysisContext {
        let c = AnalysisContext()
        let w = words()
        c.contextualStrings = [.general: w]
        log("vocabulary: \(w.count) words")
        return c
    }
}
