import AVFoundation
import Foundation

// Tests of bench.swift. No speech, no network, no microphone: the recogniser is a fake and every file is made in a
// temporary folder. The real command line is checked only where it refuses, before any speech (BENCH_CLI).

nonisolated(unsafe) var failures = 0
func check(_ ok: Bool, _ what: String) { if !ok { failures += 1; print("FAIL: \(what)") } }

final class Calls: @unchecked Sendable {
    private let lock = NSLock()
    private var names: [String] = [], locales: [String] = []
    func add(_ url: URL, _ locale: Locale) { lock.withLock { names.append(url.deletingPathExtension().lastPathComponent); locales.append(locale.identifier(.bcp47)) } }
    var seen: [String] { lock.withLock { names } }
    var localesSeen: [String] { lock.withLock { locales } }
}
struct Boom: Error { let secret: String }

let root = FileManager.default.temporaryDirectory.appendingPathComponent("bench-tests-\(UUID().uuidString)")
nonisolated(unsafe) var counter = 0

/// 100 ms of silence, or a header with no audio, or bytes that are not audio.
func wav(_ kind: String = "ok") -> Data {
    if kind == "junk" { return Data((0..<200).map { UInt8($0 % 251) }) }
    let samples = kind == "empty" ? 0 : 1600
    func le(_ v: Int, _ n: Int) -> [UInt8] { (0..<n).map { UInt8((v >> (8 * $0)) & 255) } }
    let header = Array("RIFF".utf8) + le(36 + samples * 2, 4) + Array("WAVEfmt ".utf8) + le(16, 4) + le(1, 2) + le(1, 2)
        + le(16_000, 4) + le(32_000, 4) + le(2, 2) + le(16, 2) + Array("data".utf8) + le(samples * 2, 4)
    return Data(header) + Data(count: samples * 2)
}

/// A folder of clips: name, reference bytes (nil: no .txt), audio bytes (nil: no .wav).
func folder(_ clips: [(String, Data?, Data?)]) -> URL {
    counter += 1
    let dir = root.appendingPathComponent("f\(counter)")
    try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    for (name, ref, audio) in clips {
        if let ref { try! ref.write(to: dir.appendingPathComponent(name + ".txt")) }
        if let audio { try! audio.write(to: dir.appendingPathComponent(name + ".wav")) }
    }
    return dir
}
func text(_ s: String) -> Data { Data(s.utf8) }

func speech(installed: [String] = ["en-IN", "en-US"], heard: [String: String] = [:], delayMs: [String: Int] = [:],
            throwing: String? = nil, calls: Calls = Calls()) -> Bench.Speech {
    Bench.Speech(installed: { installed }, transcribe: { url, locale in
        calls.add(url, locale)
        let name = url.deletingPathExtension().lastPathComponent
        if let ms = delayMs[name] { try await Task.sleep(for: .milliseconds(ms)) }
        if name == throwing { throw Boom(secret: "zebra") }
        return heard[name] ?? ""
    })
}
func args(_ f: URL, _ locale: String = "en-IN") -> [String] { ["--transcribe-bench", f.path, "--locale", locale] }

func tests() async {
    // Scoring: what counts as a word.
    check(Bench.words("Don\u{2019}t  Open-the/Notes, 'twenty' ZERO thirty. sixty twenty-one forty/fifty")
          == ["don't", "open", "the", "notes", "20", "0", "30", "sixty", "20", "1", "40", "50"], "words are normalised")
    // Scoring: each kind of edit is counted where it is.
    check(Bench.edits(reference: ["a", "b", "c", "d"], heard: ["a", "x", "c"]) == Bench.Edits(substitutions: 1, insertions: 0, deletions: 1), "substitution and deletion")
    check(Bench.edits(reference: ["a", "b"], heard: ["a", "b", "c", "d"]) == Bench.Edits(substitutions: 0, insertions: 2, deletions: 0), "insertions")
    check(Bench.edits(reference: ["a", "b", "c"], heard: []) == Bench.Edits(substitutions: 0, insertions: 0, deletions: 3), "nothing heard")
    check(Bench.edits(reference: [], heard: ["x"]) == Bench.Edits(substitutions: 0, insertions: 1, deletions: 0), "nothing said")
    // Percentiles are measured values (nearest rank).
    check(Bench.rank([10, 20, 30, 40], 0.5) == 20 && Bench.rank([10, 20, 30, 40], 0.95) == 40 && Bench.rank([30, 10, 20], 0.5) == 20 && Bench.rank([5], 0.95) == 5, "nearest rank")

    let spread = (1...20).map { Bench.Clip(id: $0, words: 1, errors: 0, substitutions: 0, insertions: 0, deletions: 0, exact: 1, ms: $0) }
    check(Bench.summary(spread).medianMs == 10 && Bench.summary(spread).p95Ms == 19, "summary median and p95 of 20 clips")

    // A whole run: stable order, counts, the rate over all words, timing with the setup, the locale as the model knows it.
    let before = folder([("b", text("hello world"), wav()), ("c", text("good morning robin"), wav()), ("a", text("one two three"), wav())])
    let calls = Calls()
    let r = await Bench.run(args(before, "en-in"), speech: speech(heard: ["a": "One, two three.", "b": "hello", "c": "good evening robin now"], delayMs: ["b": 40], calls: calls))
    check(r.code == 0, "a run of good clips ends with 0")
    check(calls.seen == ["a", "b", "c"] && Set(calls.localesSeen) == ["en-IN"], "clips run in name order in the locale asked for")
    let report = (try? JSONSerialization.jsonObject(with: Data(r.text.utf8))) as? [String: Any] ?? [:]
    let clips = report["clips"] as? [[String: Int]] ?? [], sum = report["summary"] as? [String: Any] ?? [:]
    check(report["locale"] as? String == "en-IN", "the locale is the model's own id")
    check(clips.map { $0["id"] } == [1, 2, 3] && clips.map { $0["words"] } == [3, 2, 3] && clips.map { $0["errors"] } == [0, 1, 2]
          && clips.map { $0["exact"] } == [1, 0, 0], "per clip words, errors and exact matches")
    check(sum["words"] as? Int == 8 && sum["errors"] as? Int == 3 && sum["substitutions"] as? Int == 1 && sum["insertions"] as? Int == 1
          && sum["deletions"] as? Int == 1 && sum["exact"] as? Int == 1 && sum["clips"] as? Int == 3 && sum["wer"] as? Double == 0.375, "summary counts and rate over all words")
    let ms = clips.compactMap { $0["ms"] }
    check(ms.count == 3 && ms[1] >= 40 && sum["median_ms"] as? Int == ms.sorted()[1] && sum["p95_ms"] as? Int == ms.max(), "time covers the whole call, median and p95 are measured")

    // Output holds only numbers and the locale, and the run leaves nothing behind.
    let secret = folder([("zebra-clip", text("zebra giraffe"), wav())])
    let listing = { try! FileManager.default.contentsOfDirectory(atPath: secret.path).sorted() }
    let files = listing()
    let p = await Bench.run(args(secret), speech: speech(heard: ["zebra-clip": "zebra giraffe"]))
    check(p.code == 0 && !p.text.contains("zebra") && !p.text.contains("giraffe") && !p.text.contains(root.path), "output has no words, names or paths")
    let pj = (try? JSONSerialization.jsonObject(with: Data(p.text.utf8))) as? [String: Any] ?? [:]
    let leaves = ((pj["clips"] as? [[String: Any]] ?? []) + [pj["summary"] as? [String: Any] ?? [:]]).flatMap { $0.values }
    check(Set(pj.keys) == ["locale", "clips", "summary"] && !leaves.isEmpty && leaves.allSatisfy { $0 is NSNumber }, "every value under clips and summary is a number")
    check(listing() == files, "the clip folder is unchanged")

    // Refusals: nonzero, a reason, no speech started, and never a word, a file name or a path.
    let good = ("ok", Optional(text("zebra one")), Optional(wav()))
    let cases: [(String, [String], String, Bench.Speech)] = [
        ("missing folder", args(root.appendingPathComponent("zebra-missing")), "missing", speech()),
        ("empty folder", args(folder([])), "no .wav or .txt", speech()),
        ("audio without reference", args(folder([("zebra", nil, wav())])), "lack", speech()),
        ("reference without audio", args(folder([("zebra", text("zebra"), nil)])), "lack", speech()),
        ("reference without words", args(folder([good, ("zebra", text("?! -- /"), wav())])), "clip 2: the reference has no words", speech()),
        ("reference not UTF-8", args(folder([("zebra", Data([0xFF, 0xFE, 0xFD]), wav())])), "not readable UTF-8", speech()),
        ("audio that is not audio", args(folder([("zebra", text("zebra"), wav("junk"))])), "cannot be opened as audio", speech()),
        ("audio of no length", args(folder([("zebra", text("zebra"), wav("empty"))])), "has no audio", speech()),
        ("unknown option", args(folder([good])) + ["--zebra", "x"], "unrecognised option", speech()),
        ("no locale", Array(args(folder([good])).prefix(2)), "both options are required", speech()),
        ("option without value", ["--locale"], "lacks its value", speech()),
        ("locale twice", args(folder([good])) + ["--locale", "en-US"], "twice", speech()),
        ("model not installed", args(folder([good]), "fr-FR"), "not installed", speech()),
    ]
    for (name, a, why, s) in cases {
        let c = Calls()
        let out = await Bench.run(a, speech: Bench.Speech(installed: s.installed, transcribe: { u, l in c.add(u, l); return "" }))
        check(out.code != 0 && out.text.contains(why) && c.seen.isEmpty, "refused: \(name)")
        check(!out.text.contains("zebra") && !out.text.contains(root.path), "refusal keeps names and paths out: \(name)")
    }

    // A clip whose analysis fails stops the run with its number only, and no partial result.
    let fail = folder([("a", text("one"), wav()), ("b", text("two"), wav())])
    let f = await Bench.run(args(fail), speech: speech(throwing: "b"))
    check(f.code == 1 && f.text.contains("clip 2") && !f.text.contains("zebra") && !f.text.contains("\"clips\""), "a failed clip is named by number alone")

    // The real command line refuses before any speech: nothing on stdout, a reason on stderr.
    guard let cli = ProcessInfo.processInfo.environment["BENCH_CLI"] else { check(false, "BENCH_CLI names the built command line"); return }
    func launch(_ a: [String]) -> (Int32, String, String) {
        let proc = Process(), out = Pipe(), err = Pipe()
        proc.executableURL = URL(fileURLWithPath: "transcribe-bench.sh").absoluteURL
        proc.currentDirectoryURL = root
        proc.arguments = a
        proc.environment = ["TRANSCRIBE_BENCH_BIN": cli, "HOME": root.path, "CFFIXED_USER_HOME": root.path, "TMPDIR": root.path, "PATH": "/usr/bin:/bin"]
        proc.standardOutput = out; proc.standardError = err
        try! proc.run(); proc.waitUntilExit()
        return (proc.terminationStatus, String(decoding: out.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self),
                String(decoding: err.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self))
    }
    let one = folder([good])
    for (name, a, why) in [("no arguments", [String](), "usage"), ("empty reference", args(folder([("zebra", text("."), wav())])), "no words"),
                           ("relative folder and locale without a model", ["--transcribe-bench", one.lastPathComponent, "--locale", "xx-ZZ"], "not installed")] {
        let (code, out, err) = launch(a)
        check(code == 2 && out.isEmpty && err.contains(why) && !err.contains("zebra") && !err.contains(root.path), "command line refuses: \(name)")
    }
}

@main enum Main {
    static func main() async {
        try! FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        await tests()
        try? FileManager.default.removeItem(at: root)
        print(failures == 0 ? "bench tests passed" : "\(failures) bench check(s) failed")
        exit(failures == 0 ? 0 : 1)
    }
}
