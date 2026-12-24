import AppKit

// The drawings, on panels that never come on the screen.

extension Tests {
    static func inkTests() {
        marksComeAndGoOneByOne()
        aMarkSitsOnItsElement()
        aDrawingHasItsColour()
        notesAndLines()
        theXTakesOneMark()
    }

    /// Ink, and the panels it made.
    @MainActor
    private final class InkRig {
        private(set) var panels: [NSPanel] = []
        private(set) var ink: Ink!
        init() {
            ink = Ink { [unowned self] r, _ in
                panels.append(HiddenPanel(contentRect: r, styleMask: .borderless, backing: .buffered, defer: true))
                return panels.last!
            }
            ink.place = { _, _ in nil }
        }
        func show(_ marks: [[String: Any]], add: Bool = false, ttl: Double = 60_000) { ink.show(id: "h3.i1", marks: marks, snapped: 0, ttlMs: ttl, add: add) }

        /// The colour of the drawing at a point of the main display (Quartz points), as red, green, blue and alpha.
        func pixel(_ x: Double, _ y: Double) -> [Int] {
            let s = NSScreen.screens[0], root = panels.first { $0.frame == s.frame }!.contentView!.layer!
            var px = [UInt8](repeating: 0, count: 4)
            let c = CGContext(data: &px, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            c.translateBy(x: -x, y: -(s.frame.height - y - 1))
            root.render(in: c)
            return px.map(Int.init)
        }
    }

    private static func mark(_ kind: String, _ x: Double, _ y: Double, _ w: Double = 100, _ h: Double = 40, _ more: [String: Any] = [:]) -> [String: Any] {
        ["kind": kind, "x": x, "y": y, "w": w, "h": h].merging(more) { $1 }
    }

    static func marksComeAndGoOneByOne() {
        let r = InkRig(), ink = r.ink!
        r.show([mark("box", 200, 200), mark("circle", 400, 200)])
        r.show([mark("box", 200, 400)], add: true)
        check(ink.kinds == ["box", "circle", "box"], "earlier marks stay when more are added")
        ink.remove(only: "arrow")
        check(ink.kinds.count == 3, "there is no arrow to remove")
        ink.remove(only: "box")
        check(ink.kinds == ["box", "circle"] && ink.isUp && ink.frames[0].contains(Coords.toAppKit(CGRect(x: 200, y: 200, width: 100, height: 40))), "the newest box goes, the first one stays")
        r.show((0..<11).map { mark("underline", 100 + Double($0) * 40, 600, 30, 10) }, add: true)
        check(ink.kinds == ["circle"] + Array(repeating: "underline", count: 11), "with more than twelve the oldest goes")
        r.show([mark("arrow", 300, 300)])
        check(ink.kinds == ["arrow"], "a new drawing takes the place of all")
        ink.remove(only: "arrow")
        check(!ink.isUp, "the last one ends the drawing")
        r.show([mark("squiggle", 300, 300), mark("label", 300, 300)])
        check(!ink.isUp, "a kind this app does not know, or a label without words, draws nothing")

        ink.keepDrawings = true
        r.show([mark("box", 200, 200)], ttl: 50)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        check(ink.isUp, "with keep_drawings it stays after its time")
        ink.keepDrawings = false
        r.show([mark("circle", 200, 400)], add: true, ttl: 50)
        check(within { !ink.isUp }, "without it all go")
    }

    static func aMarkSitsOnItsElement() {
        let r = InkRig(), ink = r.ink!
        var asked: [String] = []
        ink.place = { el, task in asked.append("\(task) \(el)"); return el == "e4" ? CGRect(x: 500, y: 300, width: 80, height: 20) : nil }
        r.show([mark("box", 10, 10, 5, 5, ["el": "e4"]), mark("box", 700, 500, 60, 20, ["el": "e9"]), ["kind": "box", "el": "e9"]])
        let at = ink.frames.map { Coords.toAppKit($0) }  // the same turn back
        check(asked.first == "h3 e4" && at.count == 2 && at[0].contains(CGPoint(x: 540, y: 310)) && !at[0].contains(CGPoint(x: 12, y: 12)), "where its element is now")
        check(at[1].contains(CGPoint(x: 730, y: 510)), "an element that is gone: where it was")
    }

    static func aDrawingHasItsColour() {
        let r = InkRig()
        func near(_ a: [Int], _ b: [Int]) -> Bool { zip(a, b).allSatisfy { abs($0 - $1) <= 12 } }
        r.show([mark("box", 200, 200, 100, 40, ["color": "#2060F0"]), mark("box", 400, 200, 100, 40, ["color": "teal"]), mark("box", 600, 200),
                mark("highlight", 200, 400, 100, 40, ["color": "#F0D000"]), mark("underline", 400, 400, 100, 40, ["n": 7, "color": "#2060F0"])])
        check(near(r.pixel(250, 194), [0x20, 0x60, 0xF0, 255]), "blue: \(r.pixel(250, 194))")
        for x in [450.0, 650] { check(near(r.pixel(x, 194), [0xD7, 0x26, 0x3D, 255]), "Robin's red without a colour that it knows: \(r.pixel(x, 194))") }
        let h = r.pixel(250, 420)
        check((60...95).contains(h[3]) && h[0] > 3 * h[2], "a highlight can be read through: \(h)")
        check(r.pixel(250, 220)[3] < 20, "a box is empty")
        check(near(r.pixel(392, 400), [0x20, 0x60, 0xF0, 255]) || near(r.pixel(400, 391), [0x20, 0x60, 0xF0, 255]), "the number of the step on its corner: \(r.pixel(392, 400))")
    }

    static func notesAndLines() {
        let r = InkRig(), ink = r.ink!, s = NSScreen.main!.frame
        r.show([["kind": "note", "text": "First this."], ["kind": "note", "text": "Then a longer one, that says what to do in words which take more than one line on the screen.", "x": 0.0, "y": 0.0]])
        check(ink.kinds.count == 2 && ink.frames.allSatisfy { abs($0.midX - s.midX) < 2 && $0.maxY > s.maxY - 200 }, "notes go to the top of the screen")
        let (a, b) = (ink.frames[0].insetBy(dx: 8, dy: 8), ink.frames[1].insetBy(dx: 8, dy: 8))
        check(!a.intersects(b) && b.height > a.height * 1.5 && b.width < 340, "one under the other, a long one in lines")
        let points = (0..<300).map { ["x": 100.0 + Double($0), "y": 300.0] }
        r.show([["kind": "path", "points": points], ["kind": "path", "points": [["x": 1.0, "y": 1.0]]], ["kind": "path"], ["kind": "note"]])
        check(ink.kinds == ["path"] && r.pixel(290, 300)[3] > 200 && r.pixel(320, 300)[3] == 0, "a line through its points, two hundred at most")
    }

    static func theXTakesOneMark() {
        let r = InkRig(), ink = r.ink!
        r.show([mark("box", 200, 200), mark("highlight", 400, 200)])
        func at(_ x: Double, _ y: Double) -> CGPoint { Coords.toAppKit(CGRect(x: x, y: y, width: 0, height: 0)).origin }
        func rest(_ p: CGPoint) { ink.pointer(at: p); RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.25)) }
        rest(at(250, 220))
        check(ink.closeFrame == nil, "inside a box the user is at work: no X")
        ink.pointer(at: at(250, 194))
        ink.pointer(at: at(250, 150))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.25))
        check(ink.closeFrame == nil, "nor for a pointer that only crosses the line")
        rest(at(250, 194))
        let x = ink.closeFrame
        check(x != nil && hypot(x!.midX - at(250, 194).x, x!.midY - at(250, 194).y) < 50, "an X beside the pointer that rests on the line")
        ink.pointer(at: CGPoint(x: x!.midX, y: x!.midY))
        check(ink.closeFrame != nil, "it waits for the pointer")
        ink.pointer(at: at(900, 700))
        check(ink.closeFrame == nil, "and goes when the pointer leaves")

        rest(at(250, 194))
        let hands = HandsRig()
        hands.screen.add("AXButton", "Save")
        hands.act(["kind": "click", "x": 140.0, "y": 110.0])
        check(ink.closeFrame == nil && ink.kinds.count == 2, "Robin's own click finds no X in its way")

        rest(at(450, 220))
        let p = r.panels.last!, button = p.contentView!.subviews.first as? ChoiceButton
        check(ink.closeFrame != nil && !p.ignoresMouseEvents, "on a highlight, everywhere")
        button?.onClick?()
        check(ink.kinds == ["box"] && ink.closeFrame == nil && ink.isUp, "a click takes that mark and no other")
        check(r.panels.dropLast().allSatisfy(\.ignoresMouseEvents) || r.panels.count == 1, "clicks go through the drawing itself")
    }
}
