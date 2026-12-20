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
                   "Robin, start teaching mode", "Robin, teach me", "quiz me on", "mock interview"]
        var seen: Set<String> = ["robin"]
        for d in dirs {
            for n in (try? fm.contentsOfDirectory(atPath: d)) ?? [] where n.hasSuffix(".app") {
                let name = String(n.dropLast(4))
                if seen.insert(name.lowercased()).inserted { out.append(name) }
            }
        }
        for s in sites where seen.insert(s.lowercased()).inserted { out.append(s) }
        // Sites come last in the scan order, so reserve their slots when capping.
        let cap = 300
        if out.count <= cap { return out }
        let tail = Array(out.suffix(sites.count))
        return Array(out.prefix(cap - tail.count)) + tail
    }

    static func context() -> AnalysisContext {
        let c = AnalysisContext()
        let w = words()
        c.contextualStrings = [.general: w]
        log("vocabulary: \(w.count) words")
        return c
    }
}
