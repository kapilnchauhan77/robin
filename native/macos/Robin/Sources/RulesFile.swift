import Foundation

/// Line edits of ~/Robin/rules.md, as pure functions on its text. Every line that is not the target stays byte for byte.
/// The reading here follows `Rules::parse` in crates/robind/src/rules.rs and only finds the lines to edit: what the
/// window shows comes from robind.
enum RulesFile {
    enum Section: String { case never = "never", askFirst = "ask first", ignoreApps = "ignore apps", quiet = "quiet hours" }

    /// `badLine`: it would not read back as one item. `openComment`: a comment that never ends hides every place for the
    /// line. `gone`: the line to replace or to remove is not in the file any more. `unclear`: more than one can be meant.
    enum Problem: Error { case badLine, openComment, gone, unclear }

    /// Adds an item after the last one of the section, in the section's own bullet style. A section that is not there is
    /// added at the end. An item that is there already is not added twice.
    static func add(_ line: String, to section: Section, in text: String) throws -> String {
        let item = try checked(line)
        var lines = parse(text)
        let own = lines.indices.filter { lines[$0].section == section.rawValue }
        let items = own.filter { !lines[$0].item.isEmpty }
        if items.contains(where: { value(lines[$0], section) == value(item, section) }) { return text }
        let ending = lines.first { !$0.ending.isEmpty }?.ending ?? Array("\n".unicodeScalars)

        guard let head = own.first else {
            // Text after an open comment would be part of the comment.
            if lines.last?.commentAfter == true { throw Problem.openComment }
            if let l = lines.last, !l.raw.isEmpty || l.ending.isEmpty { insert([], at: lines.count, in: &lines, ending) }
            let title = section.rawValue.prefix(1).uppercased() + section.rawValue.dropFirst()
            insert(Array("## \(title)".unicodeScalars), at: lines.count, in: &lines, ending)
            insert(Array("- ".unicodeScalars) + item, at: lines.count, in: &lines, ending)
            return joined(lines)
        }
        // The first of two headings with this name. The places are the line breaks outside a comment until the next heading.
        let end = lines.indices.first { $0 > head && lines[$0].isHeading } ?? lines.count
        let places = (head + 1...end).filter { !lines[$0 - 1].commentAfter }
        let last = items.last { $0 < end }
        guard let at = places.first(where: { $0 > last ?? head }) ?? places.last else { throw Problem.openComment }
        insert(styled(item, like: last.map { lines[$0] }), at: at, in: &lines, ending)
        return joined(lines)
    }

    /// robind sends no more of a line than this.
    private static let longest = 200
    /// A line as robind lists it.
    static func listed(_ line: String) -> String { string(Text(line.unicodeScalars.prefix(longest))) }

    /// Deletes every line of the section that says `item`, wherever the section goes on. A comment on such a line stays.
    /// An `item` as long as the longest that robind sends can be the start of a line. It counts when only one line has it.
    /// `cut`: robind says whether it is only the start. nil: it did not say.
    static func remove(_ item: String, from section: Section, in text: String, cut: Bool? = nil) throws -> String {
        var lines = parse(text)
        let given = Array(item.unicodeScalars), items = lines.indices.filter { lines[$0].section == section.rawValue && !lines[$0].item.isEmpty }
        var want = value(trim(given), section)
        if given.count == longest, cut != false {
            let longer = Set(items.map { value(lines[$0], section) }.filter { $0.starts(with: given) && (cut != true || $0.count > longest) })
            guard longer.count == 1 else { throw longer.isEmpty ? Problem.gone : Problem.unclear }
            want = longer.first!
        }
        let found = items.filter { value(lines[$0], section) == want }
        guard !found.isEmpty else { throw Problem.gone }
        for i in found.reversed() {
            let seen = Set(lines[i].seen)
            let comment = trim(lines[i].raw.indices.filter { !seen.contains($0) }.map { lines[i].raw[$0] })
            if !comment.isEmpty { lines[i].raw = comment; continue }
            // The file ends with a line break, or not, as before.
            if i == lines.count - 1, i > 0, lines[i].ending.isEmpty { lines[i - 1].ending = [] }
            lines.remove(at: i)
        }
        return joined(lines)
    }

    /// The one range of the quiet hours. No `old` adds `new`, no `new` removes `old`, both put `new` in the place of `old`.
    static func setQuiet(old: String?, new: String?, in text: String) throws -> String {
        guard let old else { return try new.map { try add($0, to: .quiet, in: text) } ?? text }
        guard let new else { return try remove(old, from: .quiet, in: text) }
        let item = try checked(new)
        var lines = parse(text)
        let want = trim(Array(old.unicodeScalars))
        let hits = lines.indices.filter { lines[$0].section == Section.quiet.rawValue && !want.isEmpty && lines[$0].item == want }
        guard !hits.isEmpty else { throw Problem.gone }
        for i in hits {
            let l = lines[i]
            let cut = Set(l.seen.suffix(l.item.count)), first = cut.min()
            lines[i].raw = l.raw.indices.flatMap { $0 == first ? item : cut.contains($0) ? [] : [l.raw[$0]] }
        }
        return joined(lines)
    }

    // MARK: lines

    /// Unicode scalars, not characters: to Swift "\r\n" is one character and "e\u{301}" equals "\u{e9}", but not to robind.
    private typealias Text = [Unicode.Scalar]

    private struct Line {
        var raw: Text
        var ending: Text
        /// Where robind's view of the line is in `raw`: without comments, trimmed.
        var seen: [Int] = []
        /// The section the line is in, or starts.
        var section = ""
        var isHeading = false
        /// What the rule says, without its bullet. Empty when the line is no rule.
        var item: Text = []
        /// The next line starts inside a comment.
        var commentAfter = false
    }

    private static func parse(_ text: String) -> [Line] {
        var lines: [Line] = []
        var raw: Text = []
        for c in text.unicodeScalars {
            if c != "\n" { raw.append(c); continue }
            let crlf = raw.last == "\r"
            if crlf { raw.removeLast() }
            lines.append(Line(raw: raw, ending: crlf ? ["\r", "\n"] : ["\n"]))
            raw = []
        }
        if !raw.isEmpty { lines.append(Line(raw: raw, ending: [])) }

        let open = Text("<!--".unicodeScalars), close = Text("-->".unicodeScalars)
        var section = "", comment = false
        for i in lines.indices {
            let raw = lines[i].raw
            var seen = Array(raw.indices)
            func find(_ what: Text, from: Int = 0) -> Int? {
                (from..<max(from, seen.count - what.count + 1)).first { k in what.indices.allSatisfy { raw[seen[k + $0]] == what[$0] } }
            }
            if comment, let k = find(close) { seen.removeFirst(k + 3); comment = false } else if comment { seen = [] }
            while let k = find(open) {
                if let e = find(close, from: k) { seen.removeSubrange(k..<e + 3) } else { seen.removeSubrange(k...); comment = true }
            }
            while let f = seen.first, raw[f].properties.isWhitespace { seen.removeFirst() }
            while let l = seen.last, raw[l].properties.isWhitespace { seen.removeLast() }
            let shown = seen.map { raw[$0] }
            if shown.first == "#" {
                // One # is a title, which starts no section.
                if shown.starts(with: ["#", "#"]) {
                    section = string(trim(Text(shown.drop { $0 == "#" }))).lowercased()
                    lines[i].isHeading = true
                }
            } else {
                lines[i].item = withoutBullet(shown)
            }
            lines[i].seen = seen
            lines[i].section = section
            lines[i].commentAfter = comment
        }
        return lines
    }

    private static func withoutBullet(_ line: Text) -> Text {
        if line.count > 1, ["-", "*", "+"].contains(line[0]), line[1] == " " { return trim(Text(line.dropFirst(2))) }
        let digits = line.prefix { ("0"..."9").contains($0) }.count
        if (1...3).contains(digits), line.dropFirst(digits).starts(with: [".", " "]) { return trim(Text(line.dropFirst(digits + 2))) }
        return line
    }

    /// `item` with the indent and bullet of `last`: the next number after "1.". A plain "- " when that would read back as
    /// something else (a rule without a bullet that itself starts with one).
    private static func styled(_ item: Text, like last: Line?) -> Text {
        let plain = Text("- ".unicodeScalars) + item
        guard let last, let start = last.seen.first else { return plain }
        let indent = last.raw[..<start]
        var bullet = last.seen.dropLast(last.item.count).map { last.raw[$0] }
        let digits = bullet.prefix { ("0"..."9").contains($0) }
        if let n = Int(string(Text(digits))) { bullet = Text(String(n + 1).unicodeScalars) + bullet.dropFirst(digits.count) }
        let line = bullet + item
        guard withoutBullet(line) == item else { return plain }
        return (indent.allSatisfy { $0.properties.isWhitespace } ? Text(indent) : []) + line
    }

    /// robind reads an ignored app without the backticks around it.
    private static func value(_ l: Line, _ s: Section) -> Text { value(l.item, s) }
    private static func value(_ item: Text, _ s: Section) -> Text {
        guard s == .ignoreApps else { return item }
        return trim(Text(Text(item.drop { $0 == "`" }).reversed().drop { $0 == "`" }.reversed()))
    }

    private static func checked(_ line: String) throws -> Text {
        let t = trim(Text(line.unicodeScalars))
        let broken = t.contains { CharacterSet.newlines.contains($0) }
        if t.isEmpty || broken || t[0] == "#" || line.contains("<!--") || line.contains("-->") { throw Problem.badLine }
        return t
    }

    /// Puts a line in front of line `at`. After a last line without a line break the new one is the last without one.
    private static func insert(_ raw: Text, at: Int, in lines: inout [Line], _ ending: Text) {
        var new = Line(raw: raw, ending: ending)
        if at == lines.count, at > 0, lines[at - 1].ending.isEmpty {
            lines[at - 1].ending = ending
            new.ending = []
        }
        lines.insert(new, at: at)
    }

    /// White space as Rust's `trim` sees it.
    private static func trim(_ t: Text) -> Text {
        guard let a = t.firstIndex(where: { !$0.properties.isWhitespace }),
              let b = t.lastIndex(where: { !$0.properties.isWhitespace }) else { return [] }
        return Text(t[a...b])
    }

    private static func string(_ t: Text) -> String { String(String.UnicodeScalarView(t)) }
    private static func joined(_ lines: [Line]) -> String { string(lines.flatMap { $0.raw + $0.ending }) }
}
