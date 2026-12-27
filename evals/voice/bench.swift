import AVFoundation
import Foundation

/// The offline voice bench: transcribes a folder of paired synthetic clips (`name.wav` + `name.txt`) and scores the
/// text against the references by word error. It prints only numbers: no words, names or paths, and it writes no logs.
/// The recogniser is a parameter, so the scoring, the checks of the input and the output are tested without speech.
enum Bench {
    struct Speech {
        /// BCP 47 ids of the speech models that are on this Mac. Nothing is fetched.
        var installed: @Sendable () async -> [String]
        /// The final text of one clip, from a fresh analyzer.
        var transcribe: @Sendable (URL, Locale) async throws -> String
    }

    /// A refusal. The text never holds a word, a file name or a path: clips are named by their number.
    struct Refusal: Error { let text: String }

    static let usage = "usage: --transcribe-bench <clipdir> --locale <id, for example en-IN>"
    private static let packagedUsage = "usage: Robin --transcribe-bench <folder> [--locale <id>] (default en-US)"

    // MARK: scoring

    private static let numberWords: [String: String] = {
        let names = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
                     "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty"]
        var m = Dictionary(uniqueKeysWithValues: names.enumerated().map { ($1, String($0)) })
        m["thirty"] = "30"; m["forty"] = "40"; m["fifty"] = "50"
        return m
    }()

    /// Lowercase, curly apostrophes straight, broken at whitespace, hyphen and slash, only letters, numbers and
    /// apostrophes kept, apostrophes trimmed at the edges, small number words as digits.
    static func words(_ text: String) -> [String] {
        let plain = text.lowercased().replacingOccurrences(of: "\u{2019}", with: "'").replacingOccurrences(of: "\u{2018}", with: "'")
        return plain.split(whereSeparator: { $0.isWhitespace || $0 == "-" || $0 == "/" }).compactMap { piece in
            let kept = piece.filter { $0.isLetter || $0.isNumber || $0 == "'" }
            let word = String(kept.drop(while: { $0 == "'" }).reversed().drop(while: { $0 == "'" }).reversed())
            return word.isEmpty ? nil : numberWords[word] ?? word
        }
    }

    struct Edits: Equatable { var substitutions = 0, insertions = 0, deletions = 0
        var total: Int { substitutions + insertions + deletions }
    }

    /// Word-level edit distance, split into what was substituted, inserted (heard, not said) and deleted (said, not heard).
    static func edits(reference: [String], heard: [String]) -> Edits {
        let n = reference.count, m = heard.count
        var d = [[Int]](repeating: [Int](repeating: 0, count: m + 1), count: n + 1)
        for i in 0...n { d[i][0] = i }
        for j in 0...m { d[0][j] = j }
        if n > 0 && m > 0 {
            for i in 1...n { for j in 1...m {
                d[i][j] = min(d[i - 1][j - 1] + (reference[i - 1] == heard[j - 1] ? 0 : 1), d[i - 1][j] + 1, d[i][j - 1] + 1)
            } }
        }
        var e = Edits(), i = n, j = m
        while i > 0 || j > 0 {
            if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + (reference[i - 1] == heard[j - 1] ? 0 : 1) {
                if reference[i - 1] != heard[j - 1] { e.substitutions += 1 }
                i -= 1; j -= 1
            } else if i > 0 && d[i][j] == d[i - 1][j] + 1 { e.deletions += 1; i -= 1 }
            else { e.insertions += 1; j -= 1 }
        }
        return e
    }

    /// Nearest rank, a measured value and never one in between (like `pct` in scripts/compare.py).
    static func rank(_ values: [Int], _ p: Double) -> Int {
        let s = values.sorted()
        return s.isEmpty ? 0 : s[max(Int((Double(s.count) * p).rounded(.up)), 1) - 1]
    }

    // MARK: result

    struct Clip: Codable {
        var id, words, errors, substitutions, insertions, deletions, exact, ms: Int
    }
    struct Summary: Codable {
        var clips, words, errors, substitutions, insertions, deletions, exact: Int
        var wer: Double
        var medianMs, p95Ms: Int
        enum CodingKeys: String, CodingKey { case clips, words, errors, substitutions, insertions, deletions, exact, wer
            case medianMs = "median_ms", p95Ms = "p95_ms" }
    }
    struct Report: Codable { var locale: String; var clips: [Clip]; var summary: Summary }

    static func summary(_ clips: [Clip]) -> Summary {
        let words = clips.reduce(0) { $0 + $1.words }, errors = clips.reduce(0) { $0 + $1.errors }
        let ms = clips.map(\.ms)
        return Summary(clips: clips.count, words: words, errors: errors,
                       substitutions: clips.reduce(0) { $0 + $1.substitutions }, insertions: clips.reduce(0) { $0 + $1.insertions },
                       deletions: clips.reduce(0) { $0 + $1.deletions }, exact: clips.reduce(0) { $0 + $1.exact },
                       wer: words == 0 ? 0 : (Double(errors) / Double(words) * 10_000).rounded() / 10_000,
                       medianMs: rank(ms, 0.5), p95Ms: rank(ms, 0.95))
    }

    // MARK: input

    struct Job { let audio: URL; let reference: [String] }

    /// Every paired clip of the folder in byte order of the names, all checked before any speech runs.
    static func jobs(in folder: URL) throws -> [Job] {
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: folder.path, isDirectory: &isDir), isDir.boolValue,
              let entries = try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil, options: [.skipsHiddenFiles])
        else { throw Refusal(text: "the clip folder is missing or cannot be read") }
        var pairs: [String: (wav: URL?, txt: URL?)] = [:]
        for u in entries {
            let ext = u.pathExtension.lowercased(), stem = u.deletingPathExtension().lastPathComponent
            guard ext == "wav" || ext == "txt" else { continue }
            var p = pairs[stem] ?? (nil, nil)
            if (ext == "wav" ? p.wav : p.txt) != nil { throw Refusal(text: "two clips share one name, differing only in letter case") }
            if ext == "wav" { p.wav = u } else { p.txt = u }
            pairs[stem] = p
        }
        guard !pairs.isEmpty else { throw Refusal(text: "the clip folder has no .wav or .txt files") }
        let unpaired = pairs.values.filter { $0.wav == nil || $0.txt == nil }.count
        guard unpaired == 0 else { throw Refusal(text: "\(unpaired) clip name(s) lack their .wav or .txt partner") }
        return try pairs.keys.sorted { $0.utf8.lexicographicallyPrecedes($1.utf8) }.enumerated().map { n, stem in
            let (wav, txt) = (pairs[stem]!.wav!, pairs[stem]!.txt!)
            guard let text = try? String(contentsOf: txt, encoding: .utf8) else { throw Refusal(text: "clip \(n + 1): the reference is not readable UTF-8 text") }
            let reference = words(text)
            guard !reference.isEmpty else { throw Refusal(text: "clip \(n + 1): the reference has no words") }
            guard let file = try? AVAudioFile(forReading: wav) else { throw Refusal(text: "clip \(n + 1): the audio file cannot be opened as audio") }
            guard file.length > 0 else { throw Refusal(text: "clip \(n + 1): the audio file has no audio") }
            return Job(audio: wav, reference: reference)
        }
    }

    // MARK: run

    struct Request: Sendable {
        let folder: String
        let locale: String
    }

    // The script requires an explicit locale and accepts either order of the two options.
    static func request(_ args: [String], packaged: Bool = false) throws(Refusal) -> Request {
        let syntax = packaged ? packagedUsage : usage
        if packaged, args.first != "--transcribe-bench" { throw Refusal(text: syntax) }
        var folder: String?, locale: String?, i = 0
        while i < args.count {
            guard args[i] == "--transcribe-bench" || args[i] == "--locale" else {
                throw Refusal(text: "unrecognised option\n" + syntax)
            }
            guard i + 1 < args.count else {
                throw Refusal(text: "an option lacks its value\n" + syntax)
            }
            let value = args[i + 1]
            if packaged, value.isEmpty || value.hasPrefix("-") {
                throw Refusal(text: "an option lacks its value\n" + syntax)
            }
            if args[i] == "--locale" {
                guard locale == nil else { throw Refusal(text: "--locale is given twice") }
                locale = value
            } else {
                guard folder == nil else { throw Refusal(text: "--transcribe-bench is given twice") }
                folder = value
            }
            i += 2
        }
        guard let folder, let locale = locale ?? (packaged ? "en-US" : nil) else {
            throw Refusal(text: "both options are required\n" + syntax)
        }
        if packaged {
            let normalized = locale.replacingOccurrences(of: "_", with: "-").lowercased()
            guard locale.range(of: #"^[A-Za-z]{2,8}([-_][A-Za-z0-9]{1,8})*\z"#, options: .regularExpression) != nil,
                  Locale(identifier: locale).identifier(.bcp47).lowercased() == normalized else {
                throw Refusal(text: "invalid locale ID\n" + syntax)
            }
        }
        return Request(folder: folder, locale: locale)
    }

    static func run(_ args: [String], speech: Speech) async -> (code: Int32, text: String) {
        do {
            return await run(try request(args), speech: speech)
        } catch {
            return (2, error.text)
        }
    }

    /// Returns the exit code and the text for stdout (0) or stderr (otherwise).
    static func run(_ request: Request, speech: Speech) async -> (code: Int32, text: String) {
        do {
            let jobs = try jobs(in: URL(fileURLWithPath: request.folder, isDirectory: true))
            let loc = Locale(identifier: request.locale), id = loc.identifier(.bcp47)
            guard await speech.installed().contains(id) else {
                throw Refusal(text: "the speech model for this locale is not installed on this Mac, and nothing is downloaded. Install it yourself (System Settings, Keyboard, Dictation), then run again")
            }
            var clips: [Clip] = []
            let clock = ContinuousClock()
            for (n, job) in jobs.enumerated() {
                let start = clock.now
                let heard: String
                do { heard = try await speech.transcribe(job.audio, loc) } catch { return (1, "clip \(n + 1): the speech analysis failed") }
                let ms = Int(((clock.now - start) / .milliseconds(1)).rounded())
                let e = edits(reference: job.reference, heard: words(heard))
                clips.append(Clip(id: n + 1, words: job.reference.count, errors: e.total, substitutions: e.substitutions,
                                  insertions: e.insertions, deletions: e.deletions, exact: e.total == 0 ? 1 : 0, ms: ms))
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys]
            let json = try encoder.encode(Report(locale: id, clips: clips, summary: summary(clips)))
            return (0, String(decoding: json, as: UTF8.self))
        } catch let r as Refusal {
            return (2, r.text)
        } catch {
            return (1, "the bench failed")
        }
    }

    static func finish(_ result: (code: Int32, text: String)) -> Never {
        let output = result.code == 0 ? FileHandle.standardOutput : FileHandle.standardError
        output.write(Data((result.text + "\n").utf8))
        exit(result.code)
    }
}
