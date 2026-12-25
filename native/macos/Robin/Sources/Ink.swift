import AppKit

/// Robin's ink: one transparent, click-through, non-activating panel per display, above normal windows.
/// Marks arrive in Quartz points (global, top-left origin). Only the drawing: Esc and the answer card are `AnswerOverlay`'s.
@MainActor
final class Ink {
    private var panels: [CGDirectDisplayID: NSPanel] = [:]
    private var gen = 0
    private let newPanel: @MainActor (NSRect, NSWindow.Level) -> NSPanel
    /// Marks are up, and the `ink` message they came with.
    private(set) var isUp = false
    private(set) var id = ""
    /// Marks came up or went.
    var onChange: (() -> Void)?
    var onShown: ((String, Int) -> Void)?
    /// Called once all marks are drawn (for the docs snapshot in test mode).
    var afterDraw: (() -> Void)?
    /// `keep_drawings`: marks stay until the user clears them.
    var keepDrawings = false
    /// The ink that drew last: the hands take its X away before they click.
    private(set) static weak var live: Ink?
    /// Where an element of a task's last look is now (Quartz points). The tests bring their own.
    var place: (_ el: String, _ task: String) -> CGRect? = { el, task in
        ElementStore.shared.entry(el, task: task).map { MacAX(wait: 0.1).node($0.el)?.frame ?? $0.frame }
    }
    private var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    /// One mark that is up. `shapes`: its part on each display.
    private struct Mark {
        let kind: String
        let shapes: [CALayer]
        /// Where it is, and where the pointer is on it (AppKit global points).
        let frame: CGRect
        let touches: (CGPoint) -> Bool
    }
    private var up: [Mark] = []
    static let most = 12

    /// `panel`: the tests bring ones that never come on the screen.
    init(panel: @escaping @MainActor (NSRect, NSWindow.Level) -> NSPanel = { makePanel($0, level: $1) }) { newPanel = panel }

    private func panel(for s: NSScreen) -> NSPanel {
        let id = Coords.displayID(s)
        if let p = panels[id], p.frame == s.frame { return p }
        panels[id]?.orderOut(nil)
        let p = newPanel(s.frame, NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue - 1))
        let v = NSView(frame: NSRect(origin: .zero, size: s.frame.size))
        v.wantsLayer = true
        p.contentView = v
        panels[id] = p
        return p
    }

    /// The displays changed: the panels are made again for the next marks.
    func dropPanels() {
        hideClose()
        closePanel = nil
        panels.values.forEach { $0.orderOut(nil) }
        panels = [:]
    }

    var allPanels: [NSPanel] { Array(panels.values) }

    /// Where the marks are (AppKit global points, with their words).
    var frames: [CGRect] { up.map { $0.frame.insetBy(dx: -8, dy: -8) } }
    var kinds: [String] { up.map(\.kind) }

    /// A mark as the message has it. nil: it has no place, or a kind that this app does not know.
    private struct Wanted {
        var kind: String, rect: CGRect, points: [CGPoint] = [], text: String?, color: NSColor?, n: Int?
    }

    private func wanted(_ m: [String: Any], _ task: String) -> Wanted? {
        guard let kind = m["kind"] as? String else { return nil }
        let text = (m["text"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        func quartz(_ m: [String: Any]) -> CGRect? {
            guard let x = m["x"] as? Double, let y = m["y"] as? Double else { return nil }
            return CGRect(x: x, y: y, width: m["w"] as? Double ?? 0, height: m["h"] as? Double ?? 0)
        }
        var w = Wanted(kind: kind, rect: .null, text: text, color: (m["color"] as? String).map(Ink.color), n: m["n"] as? Int)
        let given = (m["el"] as? String).flatMap { place($0, task) } ?? quartz(m)
        switch kind {
        case "path":
            w.points = (m["points"] as? [[String: Any]] ?? []).prefix(200).compactMap(quartz).map { Coords.toAppKit($0).origin }
            guard w.points.count > 1 else { return nil }
            w.rect = w.points.reduce(.null) { $0.union(CGRect(origin: $1, size: .zero)) }
        case "note":
            guard text != nil else { return nil }
            // Without a target it goes to the top of the screen.
            w.rect = given.flatMap { $0 == .zero ? nil : Coords.toAppKit($0) } ?? .null
        case "circle", "box", "underline", "highlight", "arrow", "label":
            guard let given, kind != "label" || text != nil else { return nil }
            w.rect = Coords.toAppKit(given)
        default: return nil
        }
        return w
    }

    /// `#RRGGBB`. robind knows the names. Anything else is Robin's own red.
    static func color(_ hex: String) -> NSColor {
        guard hex.count == 7, hex.hasPrefix("#"), let v = UInt32(hex.dropFirst(), radix: 16) else { return crimson }
        return rgb(v)
    }

    /// `add`: keep the marks that are up, `most` of them at once.
    func show(id: String, marks: [[String: Any]], snapped: Int, ttlMs: Double, add: Bool = false) {
        if !add || up.isEmpty { remove(animated: false) }
        hideClose()
        gen += 1
        let g = gen
        self.id = id
        Ink.live = self
        let task = String(id.prefix { $0 != "." })
        for (i, w) in marks.prefix(Ink.most).compactMap({ wanted($0, task) }).enumerated() {
            if let m = drawn(w, delay: Double(i) * 0.08) { up.append(m) }
        }
        while up.count > Ink.most { up.removeFirst().shapes.forEach { $0.removeFromSuperlayer() } }
        isUp = !up.isEmpty
        watch(isUp)
        onChange?()
        DispatchQueue.main.async { [weak self] in self?.onShown?(id, snapped) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.45) { [weak self] in
            guard let self, self.gen == g else { return }
            self.afterDraw?()
        }
        if keepDrawings { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + ttlMs / 1000) { [weak self] in
            guard let self, self.gen == g else { return }
            self.remove(animated: true)
        }
    }

    /// Draws one mark on each display that it touches.
    private func drawn(_ w: Wanted, delay: Double) -> Mark? {
        var shapes: [CALayer] = [], frame = CGRect.null, paths: [CGPath] = []
        for s in NSScreen.screens {
            if w.rect.isNull ? s != NSScreen.main : !s.frame.intersects(w.rect.insetBy(dx: -2, dy: -2)) { continue }
            let p = panel(for: s)
            guard let root = p.contentView?.layer else { continue }
            root.opacity = 1
            let shape = CALayer(), bounds = CGRect(origin: .zero, size: s.frame.size)
            shape.frame = bounds
            root.addSublayer(shape)
            var local = w
            if !w.rect.isNull { local.rect = w.rect.offsetBy(dx: -s.frame.minX, dy: -s.frame.minY) }
            local.points = w.points.map { CGPoint(x: $0.x - s.frame.minX, y: $0.y - s.frame.minY) }
            var move = CGAffineTransform(translationX: s.frame.minX, y: s.frame.minY)
            for path in draw(local, in: shape, bounds: bounds, delay: delay) {
                if let there = path.copy(using: &move) { paths.append(there); frame = frame.union(there.boundingBox) }
            }
            shapes.append(shape)
            p.orderFrontRegardless()
        }
        return shapes.isEmpty ? nil : Mark(kind: w.kind, shapes: shapes, frame: frame) { p in paths.contains { $0.contains(p) } }
    }

    /// `clear_ink{only}`: the newest mark of this kind goes.
    func remove(only kind: String) {
        if let i = up.lastIndex(where: { $0.kind == kind }) { remove(at: i) }
    }

    private func remove(at i: Int) {
        hideClose()
        if up.count == 1 { return remove(animated: true) }
        up.remove(at: i).shapes.forEach { $0.removeFromSuperlayer() }
        onChange?()
    }

    func remove(animated: Bool) {
        gen += 1
        let g = gen
        isUp = false
        up = []
        watch(false)
        onChange?()
        for p in panels.values {
            guard let root = p.contentView?.layer, !(root.sublayers ?? []).isEmpty else { continue }
            if animated && !reduceMotion {
                CATransaction.begin()
                CATransaction.setAnimationDuration(0.3)
                CATransaction.setCompletionBlock { [weak self] in
                    MainActor.assumeIsolated {
                        guard let self, self.gen == g else { return }
                        root.sublayers?.forEach { $0.removeFromSuperlayer() }
                        p.orderOut(nil)
                    }
                }
                root.opacity = 0
                CATransaction.commit()
            } else {
                root.sublayers?.forEach { $0.removeFromSuperlayer() }
                p.orderOut(nil)
            }
        }
    }

    // MARK: the X on a mark

    private var closePanel: NSPanel?
    /// The mark that the X is for. nil: no X.
    private var closing: Int?
    private var onMark: Int?
    private var last = CGPoint.zero
    private var monitors: [Any] = []
    /// The place of the X. nil: there is none.
    var closeFrame: NSRect? { closing == nil ? nil : closePanel?.frame }

    /// The pointer is watched only while marks are up.
    private func watch(_ on: Bool) {
        if !on {
            hideClose()
            monitors.forEach(NSEvent.removeMonitor)
            monitors = []
        } else if monitors.isEmpty {
            monitors = [
                NSEvent.addGlobalMonitorForEvents(matching: .mouseMoved) { [weak self] e in MainActor.assumeIsolated { if !e.isRobins { self?.pointer(at: NSEvent.mouseLocation) } } },
                NSEvent.addLocalMonitorForEvents(matching: .mouseMoved) { [weak self] e in
                    MainActor.assumeIsolated { if !e.isRobins { self?.pointer(at: NSEvent.mouseLocation) } }
                    return e
                },
            ].compactMap { $0 }
        }
    }

    /// The user's pointer is there (AppKit global points). An X comes up beside it once it rests on a mark.
    func pointer(at p: CGPoint) {
        last = p
        if let x = closeFrame {
            if x.insetBy(dx: -16, dy: -16).contains(p) { return }
            hideClose()
        }
        let i = up.lastIndex { $0.touches(p) }
        defer { onMark = i }
        guard let i, i != onMark else { return }
        let g = gen, n = up.count
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in
            guard let self, self.gen == g, self.up.count == n, self.onMark == i, self.closing == nil else { return }
            self.showClose(i, beside: self.last)
        }
    }

    private func showClose(_ i: Int, beside p: CGPoint) {
        let size = NSSize(width: 26, height: 26)
        let x = closePanel ?? newPanel(NSRect(origin: .zero, size: size), .statusBar)
        if closePanel == nil {
            x.ignoresMouseEvents = false
            // The buttons of Robin's cards, on the dark glass of a label.
            let v = NSView(frame: NSRect(origin: .zero, size: size)), b = ChoiceButton(title: "✕", primary: false, size: size)
            v.wantsLayer = true
            v.layer?.backgroundColor = glass.cgColor
            v.layer?.cornerRadius = size.height / 2
            v.addSubview(b)
            b.onClick = { [weak self] in self?.close() }
            x.contentView = v
            closePanel = x
        }
        closing = i
        let s = NSScreen.screens.first { $0.frame.contains(p) }?.frame ?? .infinite
        x.setFrame(NSRect(x: min(p.x + 10, s.maxX - size.width - 4), y: min(p.y + 10, s.maxY - size.height - 4), width: size.width, height: size.height), display: true)
        x.orderFrontRegardless()
    }

    /// A click on the X.
    func close() {
        guard let i = closing else { return }
        remove(at: i)
    }

    func hideClose() {
        closing = nil
        onMark = nil
        closePanel?.orderOut(nil)
    }

    // MARK: drawing

    private func stroke(_ path: CGPath, _ color: NSColor, in root: CALayer, delay: Double, width: CGFloat = 4) {
        let l = CAShapeLayer()
        l.path = path
        l.fillColor = nil
        l.strokeColor = color.cgColor
        l.lineWidth = width
        l.lineCap = .round
        l.lineJoin = .round
        l.shadowColor = color.cgColor
        l.shadowOpacity = 0.85
        l.shadowRadius = 7
        l.shadowOffset = .zero
        root.addSublayer(l)
        guard !reduceMotion else { return }
        let a = CABasicAnimation(keyPath: "strokeEnd")
        a.fromValue = 0
        a.toValue = 1
        a.duration = 0.25
        a.beginTime = CACurrentMediaTime() + delay
        a.fillMode = .backwards
        a.timingFunction = CAMediaTimingFunction(name: .easeOut)
        l.add(a, forKey: "draw")
    }

    /// Draws it and returns where the pointer is on it: along a line, or anywhere in an area.
    private func draw(_ w: Wanted, in root: CALayer, bounds: CGRect, delay: Double) -> [CGPath] {
        let r = w.rect, color = w.color ?? crimson
        var anchor = r  // where a label goes
        var hit: [CGPath] = []
        func line(_ p: CGPath) {
            stroke(p, color, in: root, delay: delay)
            hit.append(p.copy(strokingWithWidth: 20, lineCap: .round, lineJoin: .round, miterLimit: 1))
        }
        switch w.kind {
        case "circle":
            // A slightly loose hand-drawn loop around the element: overshoots its start a little.
            let pad: CGFloat = 8
            var e = r.insetBy(dx: -pad, dy: -pad)
            if e.width < 36 { e = e.insetBy(dx: -(36 - e.width) / 2, dy: 0) }
            if e.height < 30 { e = e.insetBy(dx: 0, dy: -(30 - e.height) / 2) }
            let p = CGMutablePath()
            let c = CGPoint(x: e.midX, y: e.midY)
            let steps = 64
            for i in 0...steps {
                let t = Double(i) / Double(steps) * 2.15 * Double.pi + 2.4
                let wobble = 1 + 0.035 * sin(Double(i) / Double(steps) * 6)
                let pt = CGPoint(x: c.x + e.width / 2 * CGFloat(cos(t) * wobble), y: c.y + e.height / 2 * CGFloat(sin(t) * wobble))
                if i == 0 { p.move(to: pt) } else { p.addLine(to: pt) }
            }
            line(p)
            anchor = e
        case "box":
            let e = r.insetBy(dx: -6, dy: -6)
            line(CGPath(roundedRect: e, cornerWidth: 8, cornerHeight: 8, transform: nil))
            anchor = e
        case "underline":
            let p = CGMutablePath()
            p.move(to: CGPoint(x: r.minX, y: r.minY - 4))
            p.addLine(to: CGPoint(x: r.maxX, y: r.minY - 5))
            line(p)
        case "arrow":
            // Comes in from the side with more room, toward the middle of the screen, and stops just short of the box.
            let c = CGPoint(x: r.midX, y: r.midY)
            var dx = bounds.midX - c.x, dy = bounds.midY - c.y
            let len = max(1, (dx * dx + dy * dy).squareRoot())
            dx /= len; dy /= len
            let reach = max(r.width, r.height) / 2 + 10
            let tip = CGPoint(x: c.x + dx * reach, y: c.y + dy * reach)
            let tail = CGPoint(x: tip.x + dx * 110, y: tip.y + dy * 110)
            let p = CGMutablePath()
            p.move(to: tail)
            p.addQuadCurve(to: tip, control: CGPoint(x: (tail.x + tip.x) / 2 - dy * 18, y: (tail.y + tip.y) / 2 + dx * 18))
            let ang = atan2(-dy, -dx)
            for s in [-0.5, 0.5] {
                p.move(to: tip)
                p.addLine(to: CGPoint(x: tip.x - 16 * cos(ang + s), y: tip.y - 16 * sin(ang + s)))
            }
            line(p)
            anchor = CGRect(x: tail.x - 1, y: tail.y - 1, width: 2, height: 2)
        case "highlight":
            let e = r.insetBy(dx: -2, dy: -2), l = CALayer()
            l.frame = e
            l.backgroundColor = color.withAlphaComponent(0.3).cgColor
            l.cornerRadius = 4
            root.addSublayer(l)
            appear(l, delay: delay)
            hit.append(CGPath(rect: e, transform: nil))
            anchor = e
        case "path":
            let p = CGMutablePath()
            p.addLines(between: w.points)
            line(p)
            anchor = CGRect(origin: w.points[0], size: .zero).insetBy(dx: -1, dy: -1)
        default:  // label, note
            break
        }
        if let t = w.text { hit.append(CGPath(rect: label(t, near: anchor, w, in: root, bounds: bounds, delay: delay + 0.2), transform: nil)) }
        if let n = w.n { number(n, at: anchor.isNull ? hit[0].boundingBox : anchor, color, in: root, bounds: bounds, delay: delay) }
        return hit
    }

    private func appear(_ l: CALayer, delay: Double) {
        guard !reduceMotion else { return }
        let f = CABasicAnimation(keyPath: "opacity")
        f.fromValue = 0
        f.toValue = 1
        f.duration = 0.15
        f.beginTime = CACurrentMediaTime() + delay
        f.fillMode = .backwards
        l.add(f, forKey: "in")
    }

    /// The number of a step, on the corner where reading starts.
    private func number(_ n: Int, at a: CGRect, _ color: NSColor, in root: CALayer, bounds: CGRect, delay: Double) {
        let c = color.usingColorSpace(.sRGB) ?? color
        let light = 0.299 * c.redComponent + 0.587 * c.greenComponent + 0.114 * c.blueComponent > 0.6
        let str = NSAttributedString(string: String(n), attributes: [.font: NSFont.systemFont(ofSize: 13, weight: .bold), .foregroundColor: light ? rgb(0x15171A) : NSColor.white])
        let size = str.size(), h: CGFloat = 22, w = max(h, ceil(size.width) + 12), l = CALayer(), tl = CATextLayer()
        l.frame = CGRect(x: min(max(a.minX - w / 2, 2), bounds.maxX - w - 2), y: min(max(a.maxY - h / 2, 2), bounds.maxY - h - 2), width: w, height: h)
        l.backgroundColor = color.cgColor
        l.cornerRadius = h / 2
        tl.string = str
        tl.contentsScale = NSScreen.main?.backingScaleFactor ?? 2
        tl.frame = CGRect(x: (w - ceil(size.width)) / 2, y: (h - ceil(size.height)) / 2, width: ceil(size.width) + 1, height: ceil(size.height))
        l.addSublayer(tl)
        root.addSublayer(l)
        appear(l, delay: delay)
    }

    private func label(_ text: String, near a: CGRect, _ mark: Wanted, in root: CALayer, bounds: CGRect, delay: Double) -> CGRect {
        let font = NSFont.systemFont(ofSize: 14, weight: .semibold), kind = mark.kind
        let str = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: gold])
        // A note can be a sentence or two.
        var size = str.size()
        if kind == "note", size.width > 300 { size = str.boundingRect(with: NSSize(width: 300, height: 400), options: [.usesLineFragmentOrigin, .usesFontLeading]).size }
        let w = ceil(size.width) + 20, h = ceil(size.height) + 10
        var x = a.isNull ? bounds.midX - w / 2 : a.midX - w / 2
        var y = a.maxY + 8  // above
        if kind == "label" { y = a.minY }
        if a.isNull {
            // At the top, under the menu bar and the notes that are there.
            y = bounds.maxY - 48 - h
            for f in root.superlayer?.sublayers?.filter({ $0 !== root }).compactMap({ $0.value(forKey: "topNote") as? CGRect }) ?? [] { y = min(y, f.minY - 8 - h) }
            root.setValue(CGRect(x: x, y: y, width: w, height: h), forKey: "topNote")
        }
        if y + h > bounds.maxY - 4 { y = a.minY - h - 8 }  // no room above: below
        x = min(max(x, bounds.minX + 6), bounds.maxX - w - 6)
        y = min(max(y, bounds.minY + 6), bounds.maxY - h - 6)
        let bg = CALayer()
        bg.frame = CGRect(x: x, y: y, width: w, height: h)
        bg.backgroundColor = glass.cgColor
        bg.cornerRadius = min(h / 2, 14)
        bg.borderWidth = 1
        bg.borderColor = (mark.color ?? gold.withAlphaComponent(0.35)).cgColor
        let tl = CATextLayer()
        tl.string = str
        tl.isWrapped = kind == "note"
        tl.contentsScale = NSScreen.main?.backingScaleFactor ?? 2
        tl.frame = CGRect(x: 10, y: (h - ceil(size.height)) / 2, width: ceil(size.width) + 2, height: ceil(size.height))
        bg.addSublayer(tl)
        root.addSublayer(bg)
        appear(bg, delay: delay)
        return bg.frame
    }
}

/// A green ring where Robin clicked. It lets clicks through and goes by itself.
@MainActor
enum ClickRing {
    private static var panel: NSPanel?
    private static var gen = 0

    /// `p`: Quartz points.
    static func show(at p: CGPoint) {
        let side: CGFloat = 48, x = panel ?? makePanel(NSRect(x: 0, y: 0, width: side, height: side), level: .statusBar)
        if panel == nil {
            let v = NSView(frame: NSRect(x: 0, y: 0, width: side, height: side)), l = CAShapeLayer()
            v.wantsLayer = true
            l.frame = v.bounds
            l.path = CGPath(ellipseIn: v.bounds.insetBy(dx: 10, dy: 10), transform: nil)
            l.fillColor = nil
            l.strokeColor = rgb(0x34C759).cgColor
            l.lineWidth = 3
            v.layer?.addSublayer(l)
            x.contentView = v
            panel = x
        }
        gen += 1
        let g = gen, c = Coords.toAppKit(CGRect(origin: p, size: .zero)).origin
        x.setFrameOrigin(NSPoint(x: c.x - side / 2, y: c.y - side / 2))
        x.orderFrontRegardless()
        if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion, let l = x.contentView?.layer?.sublayers?.first {
            let grow = CABasicAnimation(keyPath: "transform.scale"), fade = CABasicAnimation(keyPath: "opacity"), both = CAAnimationGroup()
            (grow.fromValue, grow.toValue, fade.fromValue, fade.toValue) = (0.5, 1.3, 1, 0)
            both.animations = [grow, fade]
            both.duration = 0.4
            both.timingFunction = CAMediaTimingFunction(name: .easeOut)
            both.fillMode = .forwards
            both.isRemovedOnCompletion = false
            l.add(both, forKey: "ring")
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { if gen == g { x.orderOut(nil) } }
    }
}
