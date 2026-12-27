import AppKit

// `--panel-snapshot <folder>` (PanelSnapshot.swift): the folders it refuses, that it never replaces or breaks anything, the
// pictures it writes, and that a picture without its words is not accepted. Every folder is made in the temporary folder and
// removed again: no Desktop, no screen and no window of the user's is looked at.

extension Tests {
    static func panelSnapshotTests() {
        theFoldersItRefuses()
        theFilesItWrites()
        aWriteCollisionKeepsTheOtherFile()
        aPictureWithoutItsWordsIsRefused()
    }

    private static func scratch(_ body: (URL) -> Void) {
        let d = FileManager.default.temporaryDirectory.appendingPathComponent("robin-panel-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: d) }
        body(d)
    }

    private static func folder(_ name: String, in d: URL) -> URL {
        let u = d.appendingPathComponent(name)
        try? FileManager.default.createDirectory(at: u, withIntermediateDirectories: true)
        return u
    }

    /// Two picture names are enough to ask whether a folder takes them.
    private static let twoNames = ["a.png", "b.png"]

    private static func problem(_ u: URL, desktops: [String] = []) -> String? { PanelSnapshot.folderProblem(u.path, names: twoNames, desktops: desktops) }

    /// Is the glass of the bar (dark) at this pixel of a light picture, and not its white backdrop?
    private static func barAt(_ folder: URL, _ place: String, _ x: Int) -> Bool? {
        guard let data = try? Data(contentsOf: folder.appendingPathComponent("bar-listening-\(place)-light.png")), let rep = NSBitmapImageRep(data: data),
              let c = rep.colorAt(x: x, y: 2 * Int(PanelSnapshot.pad) + 50)?.usingColorSpace(.sRGB) else { return nil }
        return c.brightnessComponent < 0.5
    }

    private static func listing(_ u: URL) -> [String] { ((try? FileManager.default.contentsOfDirectory(atPath: u.path)) ?? []).sorted() }

    private static func theFoldersItRefuses() {
        scratch { d in
            let fm = FileManager.default
            check(PanelSnapshot.folderProblem("", names: twoNames, desktops: []) != nil, "no folder named")
            check(problem(d.appendingPathComponent("missing")) != nil, "a folder that is not there is not made")
            check(fm.createFile(atPath: d.appendingPathComponent("file").path, contents: Data([1])) && problem(d.appendingPathComponent("file")) != nil, "a file is no folder")
            check(problem(folder("fresh", in: d)) == nil, "an empty folder takes them")
            let taken = folder("taken", in: d)
            fm.createFile(atPath: taken.appendingPathComponent("b.png").path, contents: Data([1]))
            check(problem(taken) == "b.png exists already", "a name that is there is never replaced: \(String(describing: problem(taken)))")
            let dangling = folder("dangling", in: d)
            try? fm.createSymbolicLink(atPath: dangling.appendingPathComponent("a.png").path, withDestinationPath: d.appendingPathComponent("nowhere").path)
            check(problem(dangling) == "a.png exists already", "and neither is a link of that name")
            let desk = folder("Desktop", in: d)
            let inside = folder("shots", in: desk)
            check(problem(desk, desktops: [desk.path]) != nil && problem(inside, desktops: [desk.path]) != nil, "not on a Desktop, nor under it")
            check(problem(folder("Desktop2", in: d), desktops: [desk.path]) == nil, "a folder that only starts with the same letters is not on it")
            let around = d.appendingPathComponent("around")
            try? fm.createSymbolicLink(atPath: around.path, withDestinationPath: inside.path)
            check(problem(around, desktops: [desk.path]) != nil, "a link into a Desktop is on it")
            let shut = folder("shut", in: d)
            try? fm.setAttributes([.posixPermissions: 0o500], ofItemAtPath: shut.path)
            check(problem(shut) != nil, "a folder that can not be written to")
            try? fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: shut.path)
        }
    }

    /// A file can appear after the folder check but before its picture is written.
    private static func aWriteCollisionKeepsTheOtherFile() {
        scratch { d in
            let other = d.appendingPathComponent("second.png")
            let saved = Data("keep".utf8)
            guard FileManager.default.createFile(atPath: other.path, contents: saved) else {
                check(false, "create the competing file")
                return
            }
            let result = PanelSnapshot.write([("first.png", Data([1])), ("second.png", Data([2]))], into: d.path)
            check(!result.refused && result.problems.count == 1, "the second write must report a failure")
            check(listing(d) == ["second.png"] && (try? Data(contentsOf: other)) == saved, "roll back only the picture this run wrote")
        }
    }

    private static func checkRefusalExit(_ folder: URL) {
        let child = Process()
        child.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
        child.environment = ["ROBIN_ONLY": "panel-snapshot", "ROBIN_PANEL_SNAPSHOT_DIR": folder.path,
                             "HOME": NSHomeDirectory(), "CFFIXED_USER_HOME": NSHomeDirectory()]
        child.standardError = FileHandle.nullDevice
        do {
            try child.run()
            child.waitUntilExit()
            check(child.terminationReason == .exit && child.terminationStatus == 2, "the snapshot command exits 2 for an occupied folder")
        } catch {
            check(false, "the snapshot test executable could not start")
        }
    }

    private static func theFilesItWrites() {
        let said = ["open a new note", "opening notes", "shopping list", "add milk"]
        logHasNone(of: said, but: []) {
            scratch { d in
                let fm = FileManager.default
                let real = folder("real", in: d)
                let link = d.appendingPathComponent("link")
                try? fm.createSymbolicLink(atPath: link.path, withDestinationPath: real.path)
                let keep = real.appendingPathComponent("notes.txt")
                fm.createFile(atPath: keep.path, contents: Data("mine".utf8))
                let first = PanelSnapshot.run(into: link.path)
                check(!first.refused && first.problems.isEmpty, "the pictures are made: \(first.problems)")
                check(listing(real) == (PanelSnapshot.fileNames + ["notes.txt"]).sorted(), "exactly the pictures and what was there: \(listing(real))")
                check((try? String(contentsOf: keep, encoding: .utf8)) == "mine", "what was there is as it was")
                check((try? fm.destinationOfSymbolicLink(atPath: link.path)) == real.path, "and the link is still a link")
                var wide: [Int: Int] = [:]
                for name in PanelSnapshot.fileNames {
                    let url = real.appendingPathComponent(name) as CFURL
                    guard let src = CGImageSourceCreateWithURL(url, nil), let p = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any],
                          let w = p[kCGImagePropertyPixelWidth] as? Int, let h = p[kCGImagePropertyPixelHeight] as? Int else { check(false, "\(name) is no picture"); continue }
                    wide[w, default: 0] += 1
                    let one = h == 248, two = h == 336
                    check(one || two || (name.hasPrefix("bar-history") && h > 336 && h <= 2 * (388 + 80)), "\(name) fits its bar and padding: \(h)")
                    if name.contains("-level") { check(w == 2880, "\(name) is as wide as the display: \(w)") } else { check(w == 1200, "\(name) has the width of every state: \(w)") }
                }
                check(wide == [1200: 20, 2880: 6], "light and dark of ten states and three places: \(wide)")
                check([barAt(real, "left-level0", 40), barAt(real, "centre-level50", 40), barAt(real, "centre-level50", 1400), barAt(real, "left-level0", 1400), barAt(real, "right-level100", 2800), barAt(real, "right-level100", 1400)] == [true, false, true, false, true, false], "the bar sits left, in the middle and right on the display")
                check(PanelSnapshot.fileNames.contains { $0.hasSuffix("-dark.png") } && PanelSnapshot.fileNames.contains { $0.hasSuffix("-light.png") }, "both appearances")
                let before = PanelSnapshot.fileNames.map { try? Data(contentsOf: real.appendingPathComponent($0)) }
                let again = PanelSnapshot.run(into: link.path)
                check(again.refused && listing(real) == (PanelSnapshot.fileNames + ["notes.txt"]).sorted(), "a second time it refuses, and adds nothing")
                check(before == PanelSnapshot.fileNames.map { try? Data(contentsOf: real.appendingPathComponent($0)) }, "and every picture is as it was")
            }
            scratch { d in
                let fm = FileManager.default
                let mine = folder("mine", in: d)
                let one = mine.appendingPathComponent(PanelSnapshot.fileName(PanelSnapshot.shots[0], "light"))
                fm.createFile(atPath: one.path, contents: Data("keep".utf8))
                checkRefusalExit(mine)
                let out = PanelSnapshot.run(into: mine.path)
                check(out.refused && (try? Data(contentsOf: one)) == Data("keep".utf8) && listing(mine).count == 1, "a picture of the user's is not replaced and nothing else is written")
                let dangling = folder("dangling", in: d)
                let name = PanelSnapshot.fileName(PanelSnapshot.shots[3], "dark")
                try? fm.createSymbolicLink(atPath: dangling.appendingPathComponent(name).path, withDestinationPath: d.appendingPathComponent("nowhere").path)
                let refused = PanelSnapshot.run(into: dangling.path)
                check(refused.refused && listing(dangling) == [name] && (try? fm.destinationOfSymbolicLink(atPath: dangling.appendingPathComponent(name).path)) == d.appendingPathComponent("nowhere").path, "a link of that name is not written through")
                let desk = folder("Desktop", in: d)
                let onDesk = PanelSnapshot.run(into: folder("shots", in: desk).path, desktops: [desk.path])
                check(onDesk.refused && listing(desk.appendingPathComponent("shots")).isEmpty, "nothing goes on a Desktop")
            }
        }
    }

    private static func aPictureWithoutItsWordsIsRefused() {
        let r = BarRig()
        r.bar.open(keyboard: false)
        defer { r.bar.close() }
        r.state("working", label: "Opening Notes\u{2026}", ms: 9000)
        guard let view = r.panel.contentView else { check(false, "the bar has a view"); return }
        let size = CGSize(width: PanelSnapshot.width, height: r.panel.frame.height + 2 * PanelSnapshot.pad)
        var pic: PanelSnapshot.Picture?
        for _ in 0..<40 where pic == nil {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            if let p = try? PanelSnapshot.draw(view, barX: PanelSnapshot.pad, size: size, backdrop: .white),
               PanelSnapshot.problem(of: p, in: view, barX: PanelSnapshot.pad, level: nil) == nil { pic = p }
        }
        guard var full = pic else { check(false, "the working bar is drawn with its words"); return }
        guard let words = view.subviews.compactMap({ $0 as? NSTextField }).first(where: { $0.stringValue == "Opening Notes\u{2026}" }) else { check(false, "the bar has its status"); return }
        // A single dark pixel inside the top margin moves only the upper edge.
        var spill = full
        let top = Int(PanelSnapshot.pad * PanelSnapshot.scale)
        let pixel = ((top - 8) * full.width + full.width / 2) * 4
        for channel in 0..<3 { spill.bytes[pixel + channel] = 0 }
        let above = PanelSnapshot.problem(of: spill, in: view, barX: PanelSnapshot.pad, level: nil)
        check(above?.hasPrefix("the bar is not in its place") == true, "a picture that spills into its upper margin is refused")
        let moved = PanelSnapshot.problem(of: full, in: view, barX: PanelSnapshot.pad + 10, level: nil)
        check(moved?.hasPrefix("the bar is not in its place") == true, "a bar that is not where it should be is refused: \(String(describing: moved))")
        let wrongLevel = PanelSnapshot.problem(of: full, in: view, barX: PanelSnapshot.pad, level: 1.75)
        check(wrongLevel?.hasSuffix("px at this level") == true, "a dot that is not as big as the level says is refused: \(String(describing: wrongLevel))")
        // The picture of the first attempt had a dot and no words: wipe them out of a good one with the colour of the glass.
        let s = Int(PanelSnapshot.scale)
        let x0 = Int(PanelSnapshot.pad + words.frame.minX) * s, x1 = Int(PanelSnapshot.pad + words.frame.maxX) * s
        let y0 = Int(PanelSnapshot.pad + view.bounds.height - words.frame.maxY) * s, y1 = Int(PanelSnapshot.pad + view.bounds.height - words.frame.minY) * s
        let glassAt = full.pixel(Int(PanelSnapshot.pad + 31) * s, Int(PanelSnapshot.pad + BarController.row / 2) * s)
        for y in y0..<y1 { for x in x0..<x1 {
            let i = (y * full.width + x) * 4
            full.bytes[i] = UInt8(glassAt.0); full.bytes[i + 1] = UInt8(glassAt.1); full.bytes[i + 2] = UInt8(glassAt.2)
        } }
        let missing = PanelSnapshot.problem(of: full, in: view, barX: PanelSnapshot.pad, level: nil)
        check(missing?.hasPrefix("NSTextField") == true && missing?.hasSuffix("shows nothing") == true, "a bar whose words are missing is refused: \(String(describing: missing))")
        let wrongWords = PanelSnapshot.Shot(name: "idle", status: "words the bar does not show") { _ in }
        check((try? PanelSnapshot.capture(wrongWords, dark: false)) == nil, "a bar that did not reach the state of its fixture gives no picture")
        var blank = full
        for i in stride(from: 0, to: blank.bytes.count, by: 4) { blank.bytes[i] = 255; blank.bytes[i + 1] = 255; blank.bytes[i + 2] = 255 }
        check(PanelSnapshot.problem(of: blank, in: view, barX: PanelSnapshot.pad, level: nil) == "the picture is blank", "so is a blank one")
    }
}
