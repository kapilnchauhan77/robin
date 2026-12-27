import AppKit

// `scripts/test-swift.sh --panel-snapshot <folder>`: pictures of the real command bar in its states, from the same fixtures as the
// bar tests (BarRig, BarFakePanel, a fake transport and fake keys). Nothing is shown, ordered or listened to, no event is
// posted, robind and the models are not contacted, and no screen or window is captured: each picture is the bar's own layers
// drawn into a bitmap over a plain backdrop. The only files written are the PNGs, to the folder that was named.

@MainActor
enum PanelSnapshot {
    struct Problem: Error { let text: String }

    static let scale: CGFloat = 2
    static let pad: CGFloat = 40
    /// The same width for every state: the bar and its padding.
    static let width = BarController.width + 2 * pad
    private static let display = BarScreen(frame: CGRect(x: 0, y: 0, width: 1440, height: 900), visible: CGRect(x: 0, y: 0, width: 1440, height: 876), topInset: 0)

    struct Shot {
        let name: String
        /// The words of the status row the bar must show: the picture is wrong when the fixture did not get there.
        let status: String
        var keyboard = false
        /// Set: the bar sits at this place of the made-up display, and the picture is as wide as the display.
        var anchor: BarAnchor?
        var level: Float?
        let prepare: @MainActor (BarRig) -> Void
    }

    private static func heard(_ r: BarRig, _ text: String) {
        _ = r.link.receive(["type": "heard", "utt": 4, "text": text, "stage": "live"])
    }

    private static func failed(_ r: BarRig) {
        _ = r.link.receive(["type": "task_state", "id": "h1", "phase": "failed", "label": "", "fix": "sign_in", "step": 3, "max": 40, "actions": 2, "ms": 9000.0])
    }

    private static func typing(_ r: BarRig) {
        r.state("working", label: "Opening Notes\u{2026}", ms: 9000)
        r.bar.field.stringValue = "Add milk to the list"
        r.bar.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: r.bar.field))
    }

    private static func history(_ r: BarRig) {
        r.bar.field.stringValue = "Make a shopping list"
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        _ = r.link.receive(["type": "typed_ok", "id": "t1", "as": "task"])
        r.state("working", label: "Opening Notes\u{2026}", step: 1, ms: 1300)
        r.state("working", label: "Making a new note\u{2026}", step: 2, ms: 2300)
        r.state("working", label: "Typing\u{2026}", step: 3, ms: 3400)
        _ = r.bar.control(r.bar.field, textView: r.bar.editor, doCommandBy: #selector(NSResponder.moveUp(_:)))
    }

    static let shots: [Shot] = [
        Shot(name: "idle", status: "") { _ in },
        Shot(name: "listening", status: "Open a new note") { heard($0, "Open a new note") },
        Shot(name: "working", status: "Opening Notes\u{2026}") { $0.state("working", label: "Opening Notes\u{2026}", ms: 9000) },
        Shot(name: "typing", status: "Paused while you type", keyboard: true, prepare: typing),
        Shot(name: "approval", status: "Waiting for your OK") { $0.state("waiting", ms: 9000) },
        Shot(name: "paused", status: "Paused") { $0.state("paused", ms: 12_000) },
        Shot(name: "disconnected", status: "Reconnecting\u{2026}", keyboard: true) { r in
            r.bar.field.stringValue = "Open a new note"
            r.bar.setReconnecting(true)
        },
        Shot(name: "error", status: "Couldn\u{2019}t finish", prepare: failed),
        Shot(name: "done", status: "Done") { r in
            r.state("working", label: "Typing\u{2026}", step: 4, ms: 9000)
            r.state("done", step: 4, ms: 15_000)
        },
        Shot(name: "history", status: "Typing\u{2026}", keyboard: true, prepare: history),
        // The microphone's level, 0 to 1, grows the dot: three places of the display, three levels, one synthetic transcript.
        Shot(name: "listening-left-level0", status: "Open a new note and add milk", anchor: .left, level: 0) { heard($0, "Open a new note and add milk") },
        Shot(name: "listening-centre-level50", status: "Open a new note and add milk", anchor: .center, level: 0.5) { heard($0, "Open a new note and add milk") },
        Shot(name: "listening-right-level100", status: "Open a new note and add milk", anchor: .right, level: 1) { heard($0, "Open a new note and add milk") },
    ]

    static let themes = ["light", "dark"]

    static func fileName(_ shot: Shot, _ theme: String) -> String { "bar-\(shot.name)-\(theme).png" }
    static var fileNames: [String] { themes.flatMap { t in shots.map { fileName($0, t) } } }

    // MARK: the folder

    /// Why `path` can not take the pictures, or nil. It must be an existing, writable folder (a link to one is fine), not on a
    /// Desktop, and hold none of `names` yet (a link of that name counts, whatever it points to): nothing is replaced.
    static func folderProblem(_ path: String, names: [String], desktops: [String]) -> String? {
        if path.isEmpty { return "no folder was named" }
        let url = URL(fileURLWithPath: path)
        let real = url.resolvingSymlinksInPath().path
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: real, isDirectory: &isDir), isDir.boolValue else { return "the folder does not exist" }
        for d in desktops {
            let desk = URL(fileURLWithPath: d).resolvingSymlinksInPath().path
            for p in [real, url.standardized.path] where p == desk || p.hasPrefix(desk + "/") { return "the folder is on a Desktop" }
        }
        guard FileManager.default.isWritableFile(atPath: real) else { return "the folder is not writable" }
        for n in names where (try? FileManager.default.attributesOfItem(atPath: real + "/" + n)) != nil { return "\(n) exists already" }
        return nil
    }

    /// The Desktop of whoever runs this, and of the home the tests were given.
    private static var desktops: [String] {
        var all = [NSHomeDirectory() + "/Desktop"]
        if let pw = getpwuid(getuid()), let h = pw.pointee.pw_dir { all.append(String(cString: h) + "/Desktop") }
        return all
    }

    // MARK: the command

    /// All pictures into `folder`, or nothing. `refused`: the folder can not take them. The problems: empty when it worked.
    static func run(into folder: String, desktops: [String]? = nil) -> (refused: Bool, problems: [String]) {
        NSApplication.shared.setActivationPolicy(.prohibited)
        if let p = folderProblem(folder, names: fileNames, desktops: desktops ?? self.desktops) { return (true, [p]) }
        var files: [(name: String, data: Data)] = []
        var problems: [String] = []
        for theme in themes {
            for shot in shots {
                do {
                    let data = try capture(shot, dark: theme == "dark")
                    files.append((fileName(shot, theme), data))
                } catch let p as Problem {
                    problems.append(p.text)
                } catch {
                    problems.append("\(shot.name): \(error)")
                }
            }
        }
        guard problems.isEmpty else { return (false, problems) }
        return write(files, into: folder)
    }

    static func write(_ files: [(name: String, data: Data)], into folder: String) -> (refused: Bool, problems: [String]) {
        var made: [URL] = []
        for f in files {
            let u = URL(fileURLWithPath: folder).appendingPathComponent(f.name)
            do {
                try f.data.write(to: u, options: .withoutOverwriting)
                made.append(u)
            } catch {
                for m in made { try? FileManager.default.removeItem(at: m) }
                return (false, ["\(f.name) could not be written (code \((error as NSError).code))"])
            }
        }
        return (false, [])
    }

    /// The switch: 0 when every picture is written, 2 for a folder that can not take them, 1 for a picture that failed.
    static func command(_ folder: String) -> Never {
        let (refused, problems) = run(into: folder)
        if problems.isEmpty {
            print("panel-snapshot: \(fileNames.count) pictures written")
            exit(0)
        }
        for p in problems { FileHandle.standardError.write(Data("panel-snapshot FAILED: \(p)\n".utf8)) }
        exit(refused ? 2 : 1)
    }

    // MARK: one picture

    /// The real bar in the state of `shot`, drawn into a PNG. The bar's views are laid out and drawn by AppKit on the main run loop
    /// first: a picture taken at once holds a dot and no words. It is looked at, and drawn again, until it has all of them.
    static func capture(_ shot: Shot, dark: Bool) throws -> Data {
        NSApplication.shared.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let r = BarRig()
        r.bar.geometry = { display }
        if let a = shot.anchor { r.bar.setAnchor(a) }
        r.bar.open(keyboard: shot.keyboard)
        defer { r.bar.close() }
        shot.prepare(r)
        if let v = shot.level { r.bar.level(v) }
        guard r.bar.currentFace.status == shot.status else { throw Problem(text: "\(shot.name): the bar is not in its state") }
        guard let view = r.panel.contentView else { throw Problem(text: "\(shot.name): the bar has no content") }
        if shot.name == "history", !r.bar.historyIsOpen { throw Problem(text: "history: the history did not open") }
        let backdrop = NSColor(white: dark ? 0.08 : 1, alpha: 1)
        let canvasWidth = shot.anchor == nil ? width : display.frame.width
        let barX = shot.anchor == nil ? pad : r.panel.frame.minX
        let size = CGSize(width: canvasWidth, height: r.panel.frame.height + 2 * pad)
        var last = "nothing was drawn"
        for _ in 0..<40 {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            let pic = try draw(view, barX: barX, size: size, backdrop: backdrop)
            if let p = problem(of: pic, in: view, barX: barX, level: shot.level.map { MicDot.scale(level: $0, reduceMotion: false) }) {
                last = p
                continue
            }
            return try png(pic, expecting: size)
        }
        throw Problem(text: "\(shot.name) \(dark ? "dark" : "light"): \(last)")
    }

    struct Picture {
        let width: Int, height: Int
        var bytes: [UInt8]
        let image: CGImage
        func pixel(_ x: Int, _ y: Int) -> (Int, Int, Int) {
            let i = y * width * 4 + x * 4
            return (Int(bytes[i]), Int(bytes[i + 1]), Int(bytes[i + 2]))
        }
        /// How far the pixel is from `base`: the largest step of a colour.
        func distance(_ x: Int, _ y: Int, from base: (Int, Int, Int)) -> Int {
            let p = pixel(x, y)
            return max(abs(p.0 - base.0), abs(p.1 - base.1), abs(p.2 - base.2))
        }
    }

    static func draw(_ view: NSView, barX: CGFloat, size: CGSize, backdrop: NSColor) throws -> Picture {
        let w = Int(size.width * scale), h = Int(size.height * scale)
        guard let layer = view.layer,
              let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
              let base = ctx.data else { throw Problem(text: "no bitmap for a picture of \(w) by \(h)") }
        ctx.scaleBy(x: scale, y: scale)
        ctx.setFillColor(backdrop.cgColor)
        ctx.fill(CGRect(origin: .zero, size: size))
        let box = view.bounds
        ctx.saveGState()
        ctx.translateBy(x: barX, y: pad)
        ctx.setFillColor(glass.cgColor)
        ctx.addPath(CGPath(roundedRect: box, cornerWidth: layer.cornerRadius, cornerHeight: layer.cornerRadius, transform: nil))
        ctx.fillPath()
        layer.render(in: ctx)
        ctx.restoreGState()
        guard let image = ctx.makeImage() else { throw Problem(text: "a picture could not be made") }
        return Picture(width: w, height: h, bytes: Array(UnsafeBufferPointer(start: base.assumingMemoryBound(to: UInt8.self), count: w * h * 4)), image: image)
    }

    private static func png(_ pic: Picture, expecting size: CGSize) throws -> Data {
        guard let data = NSBitmapImageRep(cgImage: pic.image).representation(using: .png, properties: [:]),
              let src = CGImageSourceCreateWithData(data as CFData, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any],
              props[kCGImagePropertyPixelWidth] as? Int == Int(size.width * scale), props[kCGImagePropertyPixelHeight] as? Int == Int(size.height * scale)
        else { throw Problem(text: "a picture did not come out as a PNG of \(Int(size.width * scale)) by \(Int(size.height * scale))") }
        return data
    }

    // MARK: what a picture must hold

    /// The first thing wrong with `pic`, or nil: it is the bar and fits it with its padding, every visible control has ink, the dot is
    /// there and as big as the level makes it.
    static func problem(of pic: Picture, in view: NSView, barX: CGFloat, level scaleOfDot: CGFloat?) -> String? {
        let s = Int(scale)
        // The bar is the only thing that differs from the backdrop, and sits in the padding.
        let back = pic.pixel(0, 0)
        var minX = pic.width, maxX = -1, minY = pic.height, maxY = -1
        for y in 0..<pic.height { for x in 0..<pic.width where pic.distance(x, y, from: back) > 6 {
            minX = min(minX, x); maxX = max(maxX, x); minY = min(minY, y); maxY = max(maxY, y)
        } }
        guard maxX >= 0 else { return "the picture is blank" }
        let want = (x: Int(barX) * s, y: Int(pad) * s, w: Int(view.bounds.width) * s, h: Int(view.bounds.height) * s)
        guard abs(minX - want.x) <= 3, abs(minY - want.y) <= 3, abs(maxX + 1 - (want.x + want.w)) <= 3, abs(maxY + 1 - (want.y + want.h)) <= 3 else {
            return "the bar is not in its place with its padding: \(minX),\(minY) to \(maxX),\(maxY)"
        }
        // A spot of the glass with nothing on it: between the dot and the words.
        let rowMid = view.bounds.height - BarController.row / 2
        func at(_ x: CGFloat, _ y: CGFloat) -> (Int, Int) { (Int((barX + x) * scale), Int((pad + view.bounds.height - y) * scale)) }
        let spot = at(31, rowMid)
        let glassColour = pic.pixel(spot.0, spot.1)
        func ink(_ rect: CGRect) -> Int {
            let a = at(rect.minX, rect.maxY), b = at(rect.maxX, rect.minY)
            var n = 0
            for y in max(0, a.1)..<min(pic.height, max(a.1 + 1, b.1)) { for x in max(0, a.0)..<min(pic.width, max(a.0 + 1, b.0)) where pic.distance(x, y, from: glassColour) > 40 { n += 1 } }
            return n
        }
        for v in view.subviews where !v.isHidden && v.frame.width > 0 && v.frame.height > 0 {
            if let t = v as? NSTextField, t.stringValue.isEmpty, t.placeholderAttributedString?.length ?? 0 == 0 { continue }
            if ink(v.frame) < 8 { return "\(type(of: v)) at \(Int(v.frame.minX)),\(Int(v.frame.minY)) shows nothing" }
        }
        guard let dot = view.layer?.sublayers?.first(where: { $0.bounds.size == CGSize(width: 8, height: 8) && $0.cornerRadius == 4 }) else { return "no dot" }
        let c = at(dot.position.x, dot.position.y)
        guard pic.distance(c.0, c.1, from: glassColour) > 40 else { return "the dot is not drawn" }
        if let k = scaleOfDot {
            var left = c.0, right = c.0
            while left > 0, pic.distance(left - 1, c.1, from: glassColour) > 40 { left -= 1 }
            while right < pic.width - 1, pic.distance(right + 1, c.1, from: glassColour) > 40 { right += 1 }
            let drawn = right - left + 1, expected = Int((8 * k * scale).rounded())
            if abs(drawn - expected) > 3 { return "the dot is \(drawn) px wide, \(expected) px at this level" }
        }
        return nil
    }
}
