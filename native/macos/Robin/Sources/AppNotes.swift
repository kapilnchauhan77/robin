import Foundation

/// ~/Robin/apps.md: the user's notes for single apps. A heading `## com.apple.mail` names the app by its bundle ID, and the
/// lines `- ...` under it are the notes robind adds to a task in that app. A section with no lines turns the built-in note
/// of that app off. Only what the user edits here is ever written, and only in the section of that one app: text before the
/// first heading, other headings, lines that are not notes and the line endings stay as they are.
enum AppNotes {
    /// What robind reads.
    static let fileLimit = 65_536, appLimit = 60, noteLimit = 12, characterLimit = 200

    /// Why an entry can be seen but not edited here. Editing would cut or merge text the user wrote.
    enum Locked: Equatable, Sendable {
        /// Two sections for one app.
        case twice
        /// More notes, or longer ones, than robind reads.
        case tooLong
    }

    struct Entry: Equatable, Sendable {
        /// As the heading has it.
        var id: String
        var notes: [String]
        var locked: Locked?
    }

    enum Read: Equatable, Sendable {
        case missing
        case entries([Entry])
        /// Over `fileLimit`: robind reads none of it, so nothing is shown or written.
        case tooBig
        /// Not text, or not readable.
        case unreadable

        var items: [Entry] { if case .entries(let e) = self { e } else { [] } }
        /// A file that can be added to.
        var editable: Bool { switch self { case .missing, .entries: true; case .tooBig, .unreadable: false } }
    }

    enum Failure: Error, Equatable, Sendable {
        /// The section is not as it was when the edit began.
        case changed
        case twice
        case notAnID
        case tooBig
        case tooManyApps
        case tooManyNotes
        /// `line` counts from 1.
        case tooLong(line: Int)
        case badLine(line: Int)
    }

    enum Edit: Equatable, Sendable {
        /// `expecting` is the notes the user saw. nil: the app was not in the file.
        case set(String, [String], expecting: [String]?)
        case remove(String, expecting: [String])
    }

    // MARK: reading

    /// What a file of this text says. A line that is no heading, note or blank, and a heading that is no bundle ID, is ignored.
    static func read(_ text: String) -> Read {
        if text.utf8.count > fileLimit { return .tooBig }
        let scan = Scan(text)
        var entries: [Entry] = []
        for h in scan.heads where h.valid {
            let notes = scan.notes(h)
            let twice = scan.heads.filter { $0.valid && same($0.id, h.id) }.count > 1
            if twice && entries.contains(where: { same($0.id, h.id) }) { continue }
            let tooLong = scan.bullets(h).count > noteLimit || notes.contains { $0.unicodeScalars.count > characterLimit }
            entries.append(Entry(id: h.id, notes: notes, locked: twice ? .twice : tooLong ? .tooLong : nil))
        }
        return .entries(entries)
    }

    /// A reverse-DNS name: letters, digits, dots, hyphens and underscores, with a dot in it.
    static func isID(_ s: String) -> Bool {
        s.utf8.count <= 155 && s.contains(".") && s.unicodeScalars.allSatisfy { $0.isASCII && ($0.properties.isAlphabetic || $0.properties.numericType != nil || ".-_".unicodeScalars.contains($0)) }
    }

    static func same(_ a: String, _ b: String) -> Bool { a.lowercased() == b.lowercased() }

    // MARK: what the editor sends

    /// The notes of a text typed one to a line. A leading "- " is the user's own bullet, and a blank line is nothing.
    static func notes(of text: String) -> [String] {
        text.split(omittingEmptySubsequences: true, whereSeparator: { $0.isNewline }).compactMap { raw in
            var s = raw.trimmingCharacters(in: .whitespaces)
            if s.hasPrefix("- ") { s = String(s.dropFirst(2)).trimmingCharacters(in: .whitespaces) }
            return s.isEmpty || s == "-" ? nil : s
        }
    }

    /// nil: robind reads all of these.
    static func check(_ notes: [String]) -> Failure? {
        for (i, n) in notes.enumerated() {
            if n.isEmpty || n.unicodeScalars.contains(where: { $0 == "\n" || $0 == "\r" }) { return .badLine(line: i + 1) }
            if n.unicodeScalars.count > characterLimit { return .tooLong(line: i + 1) }
        }
        return notes.count > noteLimit ? .tooManyNotes : nil
    }

    // MARK: writing

    /// The text of the file with this one edit, and nothing else changed. The edit is made on `text` as it is now, so a
    /// change by somebody else in another section stays.
    static func apply(_ edit: Edit, to text: String) -> Result<String, Failure> {
        let scan = Scan(text)
        switch edit {
        case .set(let id, let notes, let expecting):
            guard isID(id) else { return .failure(.notAnID) }
            if let f = check(notes) { return .failure(f) }
            let at = scan.heads.filter { $0.valid && same($0.id, id) }
            var raw = scan.raw
            guard let expecting else {
                guard at.isEmpty else { return .failure(.changed) }
                guard scan.heads.count < appLimit else { return .failure(.tooManyApps) }
                let eol = scan.eol
                if let last = raw.last, !Scan.ended(last) { raw[raw.count - 1] = last + eol }
                if let last = raw.last, !Scan.body(last).trimmingCharacters(in: .whitespaces).isEmpty { raw.append(eol) }
                raw.append("## \(id)\(eol)")
                raw += notes.map { "- \($0)\(eol)" }
                return sized(raw)
            }
            guard at.count <= 1 else { return .failure(.twice) }
            guard let h = at.first, scan.notes(h) == expecting else { return .failure(.changed) }
            let old = scan.bullets(h), fresh = notes.map { "- \($0)\(scan.eol)" }
            if let first = old.first {
                for i in old.reversed() { raw.remove(at: i) }
                raw.insert(contentsOf: fresh, at: first)
            } else {
                if !Scan.ended(raw[h.line]) { raw[h.line] += scan.eol }
                raw.insert(contentsOf: fresh, at: h.line + 1)
            }
            return sized(raw)
        case .remove(let id, let expecting):
            let at = scan.heads.filter { $0.valid && same($0.id, id) }
            guard at.count <= 1 else { return .failure(.twice) }
            // Gone already: nothing to do.
            guard let h = at.first else { return .success(text) }
            guard scan.notes(h) == expecting else { return .failure(.changed) }
            var raw = scan.raw
            for i in (scan.bullets(h) + [h.line]).sorted().reversed() { raw.remove(at: i) }
            return .success(raw.joined())
        }
    }

    private static func sized(_ raw: [String]) -> Result<String, Failure> {
        let out = raw.joined()
        return out.utf8.count > fileLimit ? .failure(.tooBig) : .success(out)
    }

    /// The words of the row that says what went wrong.
    static func words(_ f: Failure) -> String {
        switch f {
        case .changed: "apps.md changed outside this window."
        case .twice: "apps.md has this app twice. Edit it in the file."
        case .notAnID: "That is not an app ID."
        case .tooBig: "apps.md would be over 64 KiB, which is more than Robin reads."
        case .tooManyApps: "Robin reads notes for \(appLimit) apps at most."
        case .tooManyNotes: "Robin reads \(noteLimit) notes for an app at most."
        case .tooLong(let n): "Note \(n) is over \(characterLimit) characters."
        case .badLine(let n): "Note \(n) is not one line."
        }
    }

    /// The start of the first note, and how many more there are.
    static func preview(_ notes: [String]) -> String {
        guard let first = notes.first else { return "" }
        let cut = first.count > 70 ? String(first.prefix(69)) + "\u{2026}" : first
        return notes.count > 1 ? "\(cut) (+\(notes.count - 1) more)" : cut
    }

    // MARK: lines

    /// The file as lines that keep their own ending, and where its headings and notes are.
    private struct Scan {
        struct Head { var line: Int, end: Int, id: String, valid: Bool }
        var raw: [String] = []
        var heads: [Head] = []
        /// The ending most lines have, for what is added.
        var eol = "\n"

        init(_ text: String) {
            var cur = String.UnicodeScalarView()
            var crlf = 0, lf = 0
            var previous: Unicode.Scalar?
            for s in text.unicodeScalars {
                cur.append(s)
                if s == "\n" {
                    if previous == "\r" { crlf += 1 } else { lf += 1 }
                    raw.append(String(cur))
                    cur = String.UnicodeScalarView()
                }
                previous = s
            }
            if !cur.isEmpty { raw.append(String(cur)) }
            if crlf > lf { eol = "\r\n" }
            for (i, line) in raw.enumerated() where Scan.body(line).hasPrefix("## ") {
                let id = String(Scan.body(line).dropFirst(3)).trimmingCharacters(in: .whitespaces)
                heads.append(Head(line: i, end: raw.count, id: id, valid: AppNotes.isID(id)))
            }
            for i in heads.indices.dropLast() { heads[i].end = heads[i + 1].line }
        }

        /// The line has its ending. Not `hasSuffix("\n")`: "\r\n" is one character, which is not "\n".
        static func ended(_ line: String) -> Bool { line.unicodeScalars.last == "\n" }

        /// The line without its ending.
        static func body(_ line: String) -> String {
            var u = line.unicodeScalars[...]
            if u.last == "\n" { u.removeLast() }
            if u.last == "\r" { u.removeLast() }
            return String(u)
        }

        /// The lines of a section that start with "- ".
        func bullets(_ h: Head) -> [Int] { (h.line + 1..<h.end).filter { Scan.body(raw[$0]).hasPrefix("- ") } }

        /// Their texts, without the empty ones.
        func notes(_ h: Head) -> [String] {
            bullets(h).compactMap { i in
                let t = String(Scan.body(raw[i]).dropFirst(2)).trimmingCharacters(in: .whitespaces)
                return t.isEmpty ? nil : t
            }
        }
    }
}
