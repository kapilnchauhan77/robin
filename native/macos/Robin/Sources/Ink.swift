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
    /// `keep_drawings`: marks stay until the user clears them. Not used yet: each drawing goes after its time.
    var keepDrawings = false
    private var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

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
        panels.values.forEach { $0.orderOut(nil) }
        panels = [:]
    }

    var allPanels: [NSPanel] { Array(panels.values) }

    /// Where the marks are (AppKit global points, with room for the stroke and a label).
    static func frames(_ marks: [[String: Any]]) -> [CGRect] {
        marks.compactMap { m in
            guard let x = m["x"] as? Double, let y = m["y"] as? Double else { return nil }
            return Coords.toAppKit(CGRect(x: x, y: y, width: m["w"] as? Double ?? 0, height: m["h"] as? Double ?? 0)).insetBy(dx: -24, dy: -40)
        }
    }

    /// `add`: keep the marks that are up. Not used yet: a drawing takes the place of the one before it.
    func show(id: String, marks: [[String: Any]], snapped: Int, ttlMs: Double, add: Bool = false) {
        remove(animated: false)
        gen += 1
        let g = gen
        self.id = id
        for s in NSScreen.screens {
            let rects = marks.compactMap { m -> (String, CGRect, String?)? in
                guard let k = m["kind"] as? String, let x = m["x"] as? Double, let y = m["y"] as? Double else { return nil }
                let r = Coords.toAppKit(CGRect(x: x, y: y, width: m["w"] as? Double ?? 0, height: m["h"] as? Double ?? 0))
                guard s.frame.intersects(r.insetBy(dx: -2, dy: -2)) else { return nil }
                return (k, r.offsetBy(dx: -s.frame.minX, dy: -s.frame.minY), m["text"] as? String)
            }
            if rects.isEmpty { continue }
            let p = panel(for: s)
            guard let root = p.contentView?.layer else { continue }
            root.sublayers?.forEach { $0.removeFromSuperlayer() }
            root.opacity = 1
            for (i, (k, r, text)) in rects.enumerated() {
                draw(kind: k, rect: r, text: text, in: root, bounds: CGRect(origin: .zero, size: s.frame.size), delay: Double(i) * 0.08)
            }
            p.orderFrontRegardless()
            isUp = true
        }
        onChange?()
        DispatchQueue.main.async { [weak self] in self?.onShown?(id, snapped) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.45) { [weak self] in
            guard let self, self.gen == g else { return }
            self.afterDraw?()
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + ttlMs / 1000) { [weak self] in
            guard let self, self.gen == g else { return }
            self.remove(animated: true)
        }
    }

    /// `clear_ink{only}`: the newest mark of this kind goes. Not used yet: all marks go.
    func remove(only kind: String) { remove(animated: true) }

    func remove(animated: Bool) {
        gen += 1
        let g = gen
        isUp = false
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

    // MARK: drawing

    private func stroke(_ path: CGPath, in root: CALayer, delay: Double, width: CGFloat = 4) {
        let l = CAShapeLayer()
        l.path = path
        l.fillColor = nil
        l.strokeColor = crimson.cgColor
        l.lineWidth = width
        l.lineCap = .round
        l.lineJoin = .round
        l.shadowColor = crimson.cgColor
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

    private func draw(kind: String, rect r: CGRect, text: String?, in root: CALayer, bounds: CGRect, delay: Double) {
        var anchor = r  // where a label goes
        switch kind {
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
            stroke(p, in: root, delay: delay)
            anchor = e
        case "box":
            let e = r.insetBy(dx: -6, dy: -6)
            stroke(CGPath(roundedRect: e, cornerWidth: 8, cornerHeight: 8, transform: nil), in: root, delay: delay)
            anchor = e
        case "underline":
            let p = CGMutablePath()
            p.move(to: CGPoint(x: r.minX, y: r.minY - 4))
            p.addLine(to: CGPoint(x: r.maxX, y: r.minY - 5))
            stroke(p, in: root, delay: delay)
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
            stroke(p, in: root, delay: delay)
            anchor = CGRect(x: tail.x - 1, y: tail.y - 1, width: 2, height: 2)
        default:  // label
            break
        }
        if let t = text, !t.isEmpty { label(t, near: anchor, kind: kind, in: root, bounds: bounds, delay: delay + 0.2) }
    }

    private func label(_ text: String, near a: CGRect, kind: String, in root: CALayer, bounds: CGRect, delay: Double) {
        let font = NSFont.systemFont(ofSize: 14, weight: .semibold)
        let str = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: gold])
        let size = str.size()
        let w = ceil(size.width) + 20, h = ceil(size.height) + 10
        var x = a.midX - w / 2
        var y = a.maxY + 8  // above
        if kind == "label" { y = a.minY }
        if y + h > bounds.maxY - 4 { y = a.minY - h - 8 }  // no room above: below
        x = min(max(x, bounds.minX + 6), bounds.maxX - w - 6)
        y = min(max(y, bounds.minY + 6), bounds.maxY - h - 6)
        let bg = CALayer()
        bg.frame = CGRect(x: x, y: y, width: w, height: h)
        bg.backgroundColor = glass.cgColor
        bg.cornerRadius = h / 2
        bg.borderWidth = 1
        bg.borderColor = gold.withAlphaComponent(0.35).cgColor
        let tl = CATextLayer()
        tl.string = str
        tl.contentsScale = NSScreen.main?.backingScaleFactor ?? 2
        tl.frame = CGRect(x: 10, y: (h - ceil(size.height)) / 2, width: ceil(size.width) + 2, height: ceil(size.height))
        bg.addSublayer(tl)
        root.addSublayer(bg)
        guard !reduceMotion else { return }
        let f = CABasicAnimation(keyPath: "opacity")
        f.fromValue = 0
        f.toValue = 1
        f.duration = 0.15
        f.beginTime = CACurrentMediaTime() + delay
        f.fillMode = .backwards
        bg.add(f, forKey: "in")
    }
}
