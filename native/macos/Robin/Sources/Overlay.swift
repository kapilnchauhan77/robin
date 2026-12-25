import AppKit
import Carbon.HIToolbox

private func rgb(_ v: UInt32, _ a: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat(v >> 16 & 255) / 255, green: CGFloat(v >> 8 & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: a)
}

private let crimson = rgb(0xD7263D)
private let gold = rgb(0xE9B949)
private let glass = NSColor(srgbRed: 0.08, green: 0.09, blue: 0.10, alpha: 0.86)

/// Test mode only (--audio-file or --screen-image) with ROBIN_PANEL_CAPTURABLE=1: panels may be captured.
nonisolated func panelSharing() -> NSWindow.SharingType {
    let a = CommandLine.arguments
    let test = a.contains("--audio-file") || a.contains("--screen-image")
    return (test && ProcessInfo.processInfo.environment["ROBIN_PANEL_CAPTURABLE"] == "1") ? .readOnly : .none
}

@MainActor private func makePanel(_ frame: NSRect, level: NSWindow.Level) -> NSPanel {
    let p = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    p.level = level
    p.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
    p.ignoresMouseEvents = true
    p.hasShadow = false
    p.isOpaque = false
    p.backgroundColor = .clear
    p.hidesOnDeactivate = false
    p.isReleasedWhenClosed = false
    p.sharingType = panelSharing()  // never in screenshots, including Robin's own capture
    return p
}

/// Esc while ink or the answer card is up. A hot key registered only while one is visible: Esc is never taken otherwise,
/// and no keyboard monitoring (Input Monitoring) is needed.
@MainActor
class EscKey {
    nonisolated(unsafe) private static var target: EscKey?
    private var ref: EventHotKeyRef?
    private var installed = false
    var onPress: (() -> Void)?

    func enable() {
        guard ref == nil else { return }
        if !installed {
            installed = true
            EscKey.target = self
            var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
            InstallEventHandler(GetApplicationEventTarget(), { _, _, _ in
                DispatchQueue.main.async { MainActor.assumeIsolated { EscKey.target?.onPress?() } }
                return noErr
            }, 1, &spec, nil, nil)
        }
        let hid = EventHotKeyID(signature: OSType(0x524F_424E), id: 1)
        let rc = RegisterEventHotKey(UInt32(kVK_Escape), 0, hid, GetApplicationEventTarget(), 0, &ref)
        if rc != noErr { ref = nil; log("esc hot key unavailable (\(rc))") }
    }

    func disable() {
        if let r = ref { UnregisterEventHotKey(r) }
        ref = nil
    }
}

/// Which answer is on the card, while its text arrives (`card_text`, one id per question) and once it is whole.
struct GrowingAnswer {
    /// The answer whose text came last, and whether more of it may still show.
    private var id: String?
    private var open = false
    /// The answer that Esc closes, and its text once that is whole.
    private var shown: (id: String, whole: String?)?
    /// What the user closed, by id: the whole text, or nil while only a part of it came.
    private var closed: [String: String?] = [:]

    /// More of answer `id` came. False: another card, a clear or the user took it down, so it must not come back.
    mutating func more(_ id: String) -> Bool {
        if id != self.id { self.id = id; open = closed[id] == nil }
        if open { shown = (id, nil) }
        return open
    }

    /// The card went, or shows something else now.
    mutating func close() {
        open = false
        shown = nil
    }

    /// Esc. `ink`: the id of the marks that are up, which belong to an answer too. Returns what the user closed.
    mutating func closeByUser(ink: String?) -> [String] {
        let ids = Set([shown?.id, ink].compactMap { $0 })
        for id in ids where closed[id] == nil { closed.updateValue(id == shown?.id ? shown?.whole : nil, forKey: id) }
        close()
        return ids.sorted()
    }

    /// A whole card came, with the id of its answer. Returns what to show of it. nil: nothing, the user closed that
    /// answer. A job that an answer started comes as the answer and the news of the job: of a closed one only the news.
    /// A card without an id covers the answer, which Esc still closes, unless its text is still arriving.
    mutating func end(_ id: String?, _ text: String) -> String? {
        var text = text
        if let id, let seen = closed[id] {
            guard let seen, text.hasPrefix(seen + "\n\n") else {
                closed.updateValue(text, forKey: id)
                return nil
            }
            text = String(text.dropFirst(seen.count + 2))
        } else if let id {
            shown = (id, text)
            open = false
            return text
        }
        if open { shown = nil }
        open = false
        return text
    }
}

/// Robin's ink: one transparent, click-through, non-activating panel per display, above normal windows.
/// Marks arrive in Quartz points (global, top-left origin).
@MainActor
final class InkOverlay {
    private var panels: [CGDirectDisplayID: NSPanel] = [:]
    private var gen = 0
    private let esc: EscKey
    private let card: Card
    /// Esc keys of Robin's own that are on their way to an app.
    private var ownEsc = 0
    private var answer = GrowingAnswer()
    private var inkUp = false
    private var inkId = ""
    /// The card with buttons: this overlay's card keeps clear of it, and ink with its id goes when it goes.
    weak var choice: ChoiceCard?
    /// Esc went to the hot key, so no key monitor saw it.
    var onEsc: (() -> Void)?
    /// Esc closed this answer: nothing of it may be said any more.
    var onAnswerClosed: ((String) -> Void)?
    /// Bumped by clear (Robin, clear / Esc) and by each new request: ink prepared for an older one is dropped.
    private(set) var requestGen = 0
    /// The screen the presence mark is on: the card goes there too.
    var cardScreen: (() -> NSScreen?)? {
        get { card.screen }
        set { card.screen = newValue }
    }
    private var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }
    var onShown: ((String, Int) -> Void)?
    /// Called once all marks are drawn (for the docs snapshot in test mode).
    var afterDraw: (() -> Void)?

    init(card: Card = Card(), esc: EscKey = EscKey()) {
        self.card = card
        self.esc = esc
        esc.onPress = { [weak self] in
            guard let self, self.ownEsc == 0 else { return }
            if !self.card.isShowing { self.answer.close() }
            let closed = self.answer.closeByUser(ink: self.inkUp ? self.inkId : nil)
            self.clear()
            closed.forEach { self.onAnswerClosed?($0) }
            self.onEsc?()
        }
        card.keepClear = { [weak self] in self?.choice?.frame }
        card.onVisibility = { [weak self] in self?.syncEsc() }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.clear(); self?.panels.values.forEach { $0.orderOut(nil) }; self?.panels = [:] }
        }
    }

    private func panel(for s: NSScreen) -> NSPanel {
        let id = Coords.displayID(s)
        if let p = panels[id], p.frame == s.frame { return p }
        panels[id]?.orderOut(nil)
        let p = makePanel(s.frame, level: NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue - 1))
        let v = NSView(frame: NSRect(origin: .zero, size: s.frame.size))
        v.wantsLayer = true
        p.contentView = v
        panels[id] = p
        return p
    }

    /// A new question: whatever is still being prepared for an older one is stale.
    func newRequest() { requestGen += 1 }

    /// Esc is registered while ink or the card is visible, but never while a choice card answers to Esc, nor for the
    /// ink of a choice card that leaves Esc to the user's app.
    private func syncEsc() {
        let inkTakes = inkUp && choice?.isUp(inkId) != true
        if (inkTakes || card.isShowing) && choice?.takesKeys != true && ownEsc == 0 { esc.enable() } else { esc.disable() }
    }

    /// A task is about to press Esc in an app: the hot key must not take it, and the card and ink stay.
    func letEscThrough() {
        ownEsc += 1
        syncEsc()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in
            self?.ownEsc -= 1
            self?.syncEsc()
        }
    }

    /// The choice card `id` went, by any route: so does the ink that came with it, and only that.
    func choiceGone(_ id: String) {
        if inkUp && inkId == id { card.avoid = []; removeInk(animated: true) }
        syncEsc()
    }

    func show(id: String, marks: [[String: Any]], snapped: Int, ttlMs: Double) {
        removeInk(animated: false)
        gen += 1
        let g = gen
        inkId = id
        // Where the ink is (AppKit global points, with room for the stroke and a label): the card keeps clear of it.
        card.avoid = marks.compactMap { m in
            guard let x = m["x"] as? Double, let y = m["y"] as? Double else { return nil }
            return Coords.toAppKit(CGRect(x: x, y: y, width: m["w"] as? Double ?? 0, height: m["h"] as? Double ?? 0)).insetBy(dx: -24, dy: -40)
        }
        card.relayout()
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
            inkUp = true
        }
        syncEsc()
        DispatchQueue.main.async { [weak self] in self?.onShown?(id, snapped) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.45) { [weak self] in
            guard let self, self.gen == g else { return }
            self.afterDraw?()
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + ttlMs / 1000) { [weak self] in
            guard let self, self.gen == g else { return }
            self.removeInk(animated: true)
        }
    }

    /// `id`: the question that this card answers.
    func showCard(_ text: String, ttlMs: Double, error: Bool, id: String? = nil) {
        if !card.isShowing { answer.close() }
        guard let text = answer.end(id, text) else { log("card \(id ?? "") dropped (closed by the user)"); return }
        card.show(text, ttlMs: ttlMs, error: error, ends: id != nil)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { [weak self] in self?.afterDraw?() }
    }

    /// The answer to screen question `id` so far. Empty: it ends without words.
    func growCard(id: String, _ text: String) {
        guard answer.more(id) else { return }
        if text.isEmpty { answer.close(); card.hide() } else { card.grow(text) }
    }

    /// "Robin, clear", Esc, or a new question.
    func clear() {
        requestGen += 1
        answer.close()
        card.avoid = []
        removeInk(animated: true)
        card.hide()
    }

    /// A new robind counts its questions from 1 again: an answer the user closed before must not hide its first one.
    func newDaemon() {
        clear()
        answer = GrowingAnswer()
    }

    var cardPanel: NSPanel { card.panel }
    var inkPanels: [NSPanel] { Array(panels.values) }

    private func removeInk(animated: Bool) {
        gen += 1
        let g = gen
        inkUp = false
        syncEsc()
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

/// The answer text, on dark glass under the presence mark: at most 3 lines, fades with the ink.
@MainActor
final class Card {
    let panel: NSPanel
    private let effect = NSVisualEffectView()
    private let text = DragLabel(wrappingLabelWithString: "")
    private var gen = 0
    private let maxW: CGFloat = 520
    /// Areas the card must not cover (the marks).
    var avoid: [CGRect] = []
    var keepClear: (() -> NSRect?)?
    private var current: (String, Bool)?
    private(set) var isShowing = false
    /// The text arrived bit by bit: full width, and the place of the longest text, so that words already there stay
    /// where they are with each new one and when the whole answer ends it.
    private var grown = false
    private lazy var lineH = ceil(text.font.map(NSLayoutManager().defaultLineHeight) ?? 0)
    var onVisibility: (() -> Void)?
    var screen: (() -> NSScreen?)?
    /// Room kept under the text for buttons, a minimum width, and a callback with the placed frame (choice card).
    var extraBottom: CGFloat = 0
    var minWidth: CGFloat = 0
    var onPlaced: ((NSRect) -> Void)?
    /// Dragging the text out ends an answer card. A choice card stays: its buttons still need their text.
    var hideAfterDrag = true

    /// `panel`: the tests bring one that never comes on the screen.
    init(panel: NSPanel = makePanel(NSRect(x: 0, y: 0, width: 300, height: 40), level: .statusBar)) {
        self.panel = panel
        effect.material = .hudWindow
        effect.appearance = NSAppearance(named: .darkAqua)
        effect.state = .active
        effect.blendingMode = .behindWindow
        effect.wantsLayer = true
        effect.layer?.cornerRadius = 14
        effect.layer?.masksToBounds = true
        effect.layer?.backgroundColor = glass.withAlphaComponent(0.55).cgColor
        effect.layer?.borderWidth = 1
        effect.layer?.borderColor = NSColor.white.withAlphaComponent(0.10).cgColor
        var font = NSFont.systemFont(ofSize: 14, weight: .medium)
        if let d = font.fontDescriptor.withDesign(.rounded), let f = NSFont(descriptor: d, size: 14) { font = f }
        text.font = font
        text.maximumNumberOfLines = Card.maxLines
        text.lineBreakMode = .byWordWrapping
        text.cell?.truncatesLastVisibleLine = true
        effect.addSubview(text)
        panel.contentView = effect
        panel.alphaValue = 0
        // P6 drag-out: the text can be dragged into another app. The card stays up while dragging.
        text.onDragStart = { [weak self] in self?.gen += 1 }
        text.onDragEnd = { [weak self] in
            guard let self, self.hideAfterDrag else { return }
            let g = self.gen
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { MainActor.assumeIsolated { if self.gen == g { self.hide() } } }
        }
    }

    /// Same place rule as the presence mark (Presence.swift): under the notch or menu bar of the screen it is on.
    private func top() -> (NSScreen, CGFloat)? {
        guard let s = screen?() ?? NSScreen.main else { return nil }
        let pillTop = s.safeAreaInsets.top > 0 ? s.frame.maxY - s.safeAreaInsets.top - 6 : s.visibleFrame.maxY - 6
        return (s, pillTop - 30 - 8)
    }

    /// A read or summarized answer runs to several lines.
    static let maxLines = 10

    /// Size for the text: wraps at the maximum width, at most `maxLines` lines (the last one ends in … when cut).
    private func size(_ s: String) -> NSSize {
        let inner = maxW - 32
        let bounds = NSRect(x: 0, y: 0, width: inner, height: 1000)
        let one = text.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: 10_000, height: 1000)) ?? .zero
        if one.width <= inner { return NSSize(width: ceil(one.width), height: ceil(one.height)) }
        let wrapped = text.cell?.cellSize(forBounds: bounds) ?? .zero
        let lineH = ceil(one.height)
        return NSSize(width: inner, height: min(ceil(wrapped.height), lineH * CGFloat(Card.maxLines)))
    }

    /// Under the presence mark, unless that covers a mark: then at the bottom of the screen.
    private func place(_ w: CGFloat, _ h: CGFloat) {
        guard let (screen, topY) = top() else { return }
        // The room the card may take: a grown text keeps its top edge while it gets longer.
        let room = grown ? max(h, lineH * CGFloat(Card.maxLines) + 22 + extraBottom) : h
        var f = NSRect(x: (screen.frame.midX - w / 2).rounded(), y: topY - room, width: w, height: room)
        let avoid = self.avoid + [keepClear?()].compactMap { $0 }
        if avoid.contains(where: { $0.intersects(f) }) {
            f.origin.y = screen.visibleFrame.minY + 28
            if avoid.contains(where: { $0.intersects(f) }) { f.origin.y = screen.visibleFrame.midY - room / 2 }
        }
        f = NSRect(x: f.minX, y: f.maxY - h, width: w, height: h)
        panel.setFrame(f, display: true)
        onPlaced?(f)
    }

    func relayout() {
        guard let (s, e) = current, panel.isVisible else { return }
        layout(s, error: e)
    }

    private func layout(_ s: String, error: Bool) {
        text.stringValue = s
        text.dragText = s
        text.textColor = error ? rgb(0xFF8A8A) : NSColor.white.withAlphaComponent(0.95)
        text.preferredMaxLayoutWidth = maxW - 32
        let fit = size(s)
        let w = grown ? maxW : max(fit.width + 32, minWidth), h = fit.height + 22 + extraBottom
        text.frame = NSRect(x: 16, y: 11 + extraBottom, width: fit.width + 1, height: fit.height)
        effect.frame = NSRect(x: 0, y: 0, width: w, height: h)
        place(w, h)
    }

    /// `ends`: this is the whole of the text that grew on the card.
    func show(_ s: String, ttlMs: Double, error: Bool, ends: Bool = false) {
        guard top() != nil else { log("card dropped: no screen"); return }
        grown = grown && isShowing && ends
        text.cell?.setAccessibilityElement(true)
        current = (s, error)
        layout(s, error: error)
        appear()
        let f = panel.frame
        log("card shown chars=\(s.count) at \(Int(f.minX)),\(Int(f.minY)) \(Int(f.width))x\(Int(f.height)) ttl=\(Int(ttlMs))ms")
        hide(afterMs: ttlMs)
    }

    /// The answer so far, on the card that is up or on a new one. `show` ends it with the whole text and its own time.
    func grow(_ s: String) {
        guard top() != nil else { return }
        grown = true
        // VoiceOver gets the whole answer once, from `show`, not each piece of it.
        text.cell?.setAccessibilityElement(false)
        current = (s, false)
        layout(s, error: false)
        if !isShowing { appear() }
        // Only for a daemon that went away: it always ends a text, within its 20 s wait for the model.
        hide(afterMs: 25_000)
    }

    private func appear() {
        panel.ignoresMouseEvents = false   // so the text can be dragged out
        panel.orderFrontRegardless()
        isShowing = true
        onVisibility?()
        NSAnimationContext.runAnimationGroup { c in
            c.duration = 0.18
            panel.animator().alphaValue = 1
        }
    }

    private func hide(afterMs ms: Double) {
        gen += 1
        let g = gen
        DispatchQueue.main.asyncAfter(deadline: .now() + ms / 1000) { [weak self] in
            guard let self, self.gen == g else { return }
            self.hide()
        }
    }

    func hide() {
        gen += 1
        let g = gen
        if isShowing {
            log("card hidden")
            isShowing = false
            onVisibility?()
        }
        NSAnimationContext.runAnimationGroup({ c in
            c.duration = 0.3
            panel.animator().alphaValue = 0
        }, completionHandler: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.gen == g else { return }
                self.panel.orderOut(nil)
                self.panel.ignoresMouseEvents = true
            }
        })
    }
}

/// A pill button in its own small panel, so the card around it stays click-through.
@MainActor
final class ChoiceButton: NSView {
    let title: String
    let primary: Bool
    var onClick: (() -> Void)?
    private var hover = false

    init(title: String, primary: Bool, size: NSSize) {
        self.title = title
        self.primary = primary
        super.init(frame: NSRect(origin: .zero, size: size))
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }
    required init?(coder: NSCoder) { fatalError() }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseEntered(with event: NSEvent) { hover = true; needsDisplay = true }
    override func mouseExited(with event: NSEvent) { hover = false; needsDisplay = true }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {
        if bounds.contains(convert(event.locationInWindow, from: nil)) { onClick?() }
    }

    // It draws itself, so VoiceOver has to be told what it is.
    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .button }
    override func accessibilityLabel() -> String? { title }
    override func accessibilityPerformPress() -> Bool { onClick?(); return onClick != nil }

    override func draw(_ dirty: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: bounds.height / 2, yRadius: bounds.height / 2)
        (primary ? NSColor.white.withAlphaComponent(hover ? 1 : 0.92) : NSColor.white.withAlphaComponent(hover ? 0.20 : 0.10)).setFill()
        path.fill()
        if !primary { NSColor.white.withAlphaComponent(0.14).setStroke(); path.lineWidth = 1; path.stroke() }
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 13, weight: .semibold),
            .foregroundColor: primary ? rgb(0x15171A) : NSColor.white.withAlphaComponent(0.92),
        ]
        let sz = (title as NSString).size(withAttributes: attrs)
        (title as NSString).draw(at: NSPoint(x: (bounds.width - sz.width) / 2, y: (bounds.height - sz.height) / 2), withAttributes: attrs)
    }

    static func width(_ title: String) -> CGFloat {
        let w = (title as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 13, weight: .semibold)]).width
        return max(64, ceil(w) + 28)
    }
}

/// `choice_card`: the answer-card look with two buttons. Enter = yes, Esc = no (global and local key monitors that only
/// observe, except when Robin is the front app). One at a time: a new card answers the old one `ok:false`.
/// A panel that can take typing (a lesson card's answer field) without activating Robin: it becomes key only when the
/// user clicks into it.
private final class KeyPanel: NSPanel {
    override var canBecomeKey: Bool { true }
}

extension NSWindow {
    /// The settings window, or a sheet or popover on it. Only that window of Robin's has a title bar: the mark, the ink
    /// and the cards are borderless panels.
    var isSettings: Bool { styleMask.contains(.titled) || (sheetParent ?? parent)?.isSettings ?? false }
}

/// Which keys answer a choice card. Keys typed in any app reach the card too, so a Return right after it appeared, or
/// after any other key since then, belongs to what the user is typing and approves nothing. A click or a spoken yes
/// still does.
struct ChoiceKeys {
    enum Use { case yes, no, none }
    private var typed = false

    /// `plain`: without Cmd, Ctrl or Option. `age`: seconds since the card appeared.
    mutating func press(_ code: UInt16, plain: Bool, repeated: Bool, age: TimeInterval) -> Use {
        switch code {
        case 36, 76: return plain && !repeated && !typed && age > 1 ? .yes : .none
        case 53: return plain && !repeated && age > 0.25 ? .no : .none
        default: typed = true; return .none
        }
    }

    /// Whether a click on a button that says yes counts. A new card can take the place of another one just as the user
    /// clicks, so a click right after it appeared was meant for the old one. The no button always counts.
    static func clickCounts(age: TimeInterval) -> Bool { age > 0.5 }
}

/// With `options` (a task's question, at most 4) each option is a button answered with `choice{ok:true, option}`.
/// With `input` (a lesson's question, docs/TEACH.md) a text field above the buttons: Return sends `choice{ok:true, text}`.
@MainActor
final class ChoiceCard {
    private let daemon: Daemon
    private let card = Card()
    private var yesPanel: NSPanel?
    private var noPanel: NSPanel?
    private var optionPanels: [(NSPanel, CGFloat)] = []
    private var inputPanel: NSPanel?
    private let inputH: CGFloat = 26
    private var yesW: CGFloat = 64, noW: CGFloat = 64
    private var currentId: String?
    private var lastId = ""
    /// The card with this id went, by any route.
    var onGone: ((String) -> Void)?
    var frame: NSRect? { currentId == nil ? nil : card.panel.frame }
    /// Enter and Esc answer the card that is up.
    var takesKeys: Bool { globalMon != nil }
    /// A card that Enter and Esc answer is up.
    private(set) static var takesEsc = false
    func isUp(_ id: String) -> Bool { currentId == id }
    func isGone(_ id: String) -> Bool { currentId == nil && lastId == id }
    func relayout() { if currentId != nil { card.relayout() } }
    private var gen = 0
    private var shownAt = Date.distantPast
    private var keys = ChoiceKeys()
    private var globalMon: Any?
    private var localMon: Any?
    private let buttonH: CGFloat = 28
    var screen: (() -> NSScreen?)? {
        get { card.screen }
        set { card.screen = newValue }
    }

    init(daemon: Daemon) {
        self.daemon = daemon
        card.extraBottom = 42
        card.minWidth = 240
        card.hideAfterDrag = false
        card.onPlaced = { [weak self] f in self?.placeButtons(f) }
    }

    /// `keys: false` (an unasked ambient card): only a click answers it, so Enter and Esc stay with the user's app.
    /// An empty `yes` shows the `no` button only, and Enter does not answer it.
    func show(id: String, text: String, yes: String, no: String, ttlMs: Double, keys: Bool = true, options: [String] = [], input: Bool = false) {
        if let old = currentId { answer(old, false, why: "replaced") }
        gen += 1
        let g = gen
        currentId = id
        lastId = id
        let yt = String(yes.prefix(20)), nt = String(no.prefix(20))
        yesW = yt.isEmpty ? 0 : ChoiceButton.width(yt)
        noW = ChoiceButton.width(nt)
        let yp = yt.isEmpty ? nil : buttonPanel(yt, primary: true) { [weak self] in
            guard let self, self.clickCounts() else { return }
            self.answer(id, true)
        }
        let np = buttonPanel(nt, primary: false) { [weak self] in self?.answer(id, false) }
        yesPanel = yp
        noPanel = np
        optionPanels = options.prefix(4).enumerated().map { i, o in
            let t = String(o.prefix(20))
            return (buttonPanel(t, primary: i == 0) { [weak self] in
                guard let self, self.clickCounts() else { return }
                self.pick(id, i)
            }, ChoiceButton.width(t))
        }
        inputPanel = input ? inputField(id) : nil
        card.extraBottom = input ? 42 + inputH + 8 : 42
        let row = optionPanels.reduce(yesW + noW) { $0 + $1.1 + 8 } + 48
        card.minWidth = max(input ? 360 : 240, row)
        // The card's own timer runs a little longer than ours, so ours always answers first.
        card.show(text, ttlMs: ttlMs + 1000, error: false)
        for p in [yp, np, inputPanel].compactMap({ $0 }) + optionPanels.map(\.0) {
            p.alphaValue = 0
            p.orderFrontRegardless()
            NSAnimationContext.runAnimationGroup { c in c.duration = 0.18; p.animator().alphaValue = 1 }
        }
        shownAt = Date()
        self.keys = ChoiceKeys()
        if keys { installKeys() } else { removeKeys() }
        log("choice card \(id) shown chars=\(text.count) ttl=\(Int(ttlMs))ms")
        DispatchQueue.main.asyncAfter(deadline: .now() + ttlMs / 1000) { [weak self] in
            guard let self, self.gen == g else { return }
            self.answer(id, false, why: "timeout")
        }
    }

    private func clickCounts() -> Bool { ChoiceKeys.clickCounts(age: Date().timeIntervalSince(shownAt)) }

    /// The typed-answer field. It takes the keyboard only after the user clicks into it; Return sends the text.
    private func inputField(_ id: String) -> NSPanel {
        let p = KeyPanel(contentRect: NSRect(x: 0, y: 0, width: 300, height: inputH), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        p.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = false
        p.hidesOnDeactivate = false
        p.isReleasedWhenClosed = false
        p.becomesKeyOnlyIfNeeded = true
        p.sharingType = panelSharing()
        let f = NSTextField(frame: NSRect(x: 0, y: 0, width: 300, height: inputH))
        f.placeholderString = "Type your answer, then Return"
        f.appearance = NSAppearance(named: .darkAqua)
        f.bezelStyle = .roundedBezel
        f.font = NSFont.systemFont(ofSize: 13)
        f.autoresizingMask = [.width]
        f.target = self
        f.action = #selector(submitTyped(_:))
        p.contentView = f
        return p
    }

    @objc private func submitTyped(_ sender: NSTextField) {
        let t = sender.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let id = currentId, !t.isEmpty else { return }
        currentId = nil
        gen += 1
        takeDown()
        log("choice \(id) typed chars=\(t.count)")
        daemon.send(["type": "choice", "id": id, "ok": true, "text": String(t.prefix(2000))])
    }

    private func buttonPanel(_ title: String, primary: Bool, _ onClick: @escaping () -> Void) -> NSPanel {
        let w = ChoiceButton.width(title)
        let p = makePanel(NSRect(x: 0, y: 0, width: w, height: buttonH), level: NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1))
        p.ignoresMouseEvents = false
        let v = ChoiceButton(title: title, primary: primary, size: NSSize(width: w, height: buttonH))
        v.onClick = onClick
        p.contentView = v
        return p
    }

    /// Buttons sit in the reserved row under the text, right-aligned: [no] [options…] [yes].
    private func placeButtons(_ f: NSRect) {
        let y = f.minY + 10
        var x = f.maxX - 16
        let right: [(NSPanel, CGFloat)] = (yesPanel.map { [($0, yesW)] } ?? []) + optionPanels.reversed()
        for (p, w) in right {
            x -= w
            p.setFrame(NSRect(x: x, y: y, width: w, height: buttonH), display: true)
            x -= 8
        }
        noPanel?.setFrame(NSRect(x: x - noW, y: y, width: noW, height: buttonH), display: true)
        inputPanel?.setFrame(NSRect(x: f.minX + 16, y: y + buttonH + 8, width: f.width - 32, height: inputH), display: true)
    }

    private func takeDown() {
        removeKeys()
        for p in [yesPanel, noPanel, inputPanel].compactMap({ $0 }) + optionPanels.map(\.0) { p.orderOut(nil) }
        yesPanel = nil
        noPanel = nil
        inputPanel = nil
        optionPanels = []
        card.hide()
        onGone?(lastId)
    }

    private func pick(_ id: String, _ index: Int) {
        guard currentId == id else { return }
        currentId = nil
        gen += 1
        takeDown()
        log("choice \(id) option=\(index)")
        daemon.send(["type": "choice", "id": id, "ok": true, "option": index])
    }

    /// `why`: `timeout` or `replaced` when no button answered it.
    private func answer(_ id: String, _ ok: Bool, why: String? = nil) {
        guard currentId == id else { return }
        currentId = nil
        gen += 1
        takeDown()
        log("choice \(id) ok=\(ok)\(why.map { " why=\($0)" } ?? "")")
        var m: [String: Any] = ["type": "choice", "id": id, "ok": ok]
        if let why { m["why"] = why }
        daemon.send(m)
    }

    /// Takes the card `id` down without answering: the daemon already has its answer (a spoken yes or no, or the task
    /// ended). Any other card stays.
    func dismiss(id: String) {
        guard currentId == id else { return }
        currentId = nil
        gen += 1
        takeDown()
    }

    /// robind restarted and knows no card: whatever is up goes, unanswered. True when it was one the user had asked for.
    func dismissAll() -> Bool {
        guard let id = currentId else { return false }
        let asked = ChoiceCard.askedFor(id, keys: takesKeys, input: inputPanel != nil)
        dismiss(id: id)
        return asked
    }

    /// A card with keys or an answer field, or a click-only one that follows a request: a lesson's (`l`), forget a
    /// contact (`cf`) or a topic (`tf`), pick a project or document (`ex.c`), cancel or start a job (`jb.c`, `jb.o`).
    nonisolated static func askedFor(_ id: String, keys: Bool, input: Bool) -> Bool {
        keys || input || ["l", "cf", "tf", "ex.c", "jb.c", "jb.o"].contains { id.hasPrefix($0) }
    }

    private func installKeys() {
        removeKeys()
        ChoiceCard.takesEsc = true
        globalMon = NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { [weak self] e in
            MainActor.assumeIsolated { _ = self?.key(e) }
        }
        localMon = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in
            // A key typed in the settings window is for that window: Return there must not press "Send" here.
            let used = MainActor.assumeIsolated { e.window?.isSettings == true ? false : self?.key(e) ?? false }
            return used ? nil : e
        }
    }

    private func removeKeys() {
        ChoiceCard.takesEsc = false
        if let m = globalMon { NSEvent.removeMonitor(m) }
        if let m = localMon { NSEvent.removeMonitor(m) }
        globalMon = nil
        localMon = nil
    }

    /// True when the key was used. Robin's own synthetic keys never answer.
    private func key(_ e: NSEvent) -> Bool {
        guard let id = currentId, !e.isRobins else { return false }
        let plain = e.modifierFlags.intersection([.command, .control, .option]).isEmpty
        switch keys.press(e.keyCode, plain: plain, repeated: e.isARepeat, age: Date().timeIntervalSince(shownAt)) {
        case .yes:
            guard yesPanel != nil else { return false }
            answer(id, true); return true
        case .no: answer(id, false); return true
        case .none: return false
        }
    }
}

/// The card's text. Dragging it out gives the whole answer as plain text (the card itself may show less).
@MainActor
final class DragLabel: NSTextField, NSDraggingSource {
    var dragText = ""
    var onDragStart: (() -> Void)?
    var onDragEnd: (() -> Void)?
    private var downAt: NSPoint?

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { downAt = event.locationInWindow }
    override func mouseDragged(with event: NSEvent) {
        guard let d = downAt, hypot(event.locationInWindow.x - d.x, event.locationInWindow.y - d.y) > 4, !dragText.isEmpty else { return }
        downAt = nil
        let item = NSDraggingItem(pasteboardWriter: dragText as NSString)
        let img = NSImage(size: bounds.size)
        if let rep = bitmapImageRepForCachingDisplay(in: bounds) {
            cacheDisplay(in: bounds, to: rep)
            img.addRepresentation(rep)
        }
        item.setDraggingFrame(bounds, contents: img)
        onDragStart?()
        beginDraggingSession(with: [item], event: event, source: self)
    }
    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation { .copy }
    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) { onDragEnd?() }
}

/// Test mode: renders the fixed screenshot with the ink, card and presence mark on top, to a PNG (docs/ink-*.png).
@MainActor
enum InkSnapshot {
    static func write(to path: String, background: String, screen s: NSScreen, ink: [NSPanel], glassy: [NSPanel]) {
        let scale = s.backingScaleFactor
        let W = Int(s.frame.width * scale), H = Int(s.frame.height * scale)
        guard let ctx = CGContext(data: nil, width: W, height: H, bitsPerComponent: 8, bytesPerRow: 0,
                                  space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return }
        if let bg = NSImage(contentsOfFile: background)?.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            ctx.draw(bg, in: CGRect(x: 0, y: 0, width: W, height: H))
        }
        for p in ink + glassy where p.isVisible && p.alphaValue > 0 {
            guard let v = p.contentView, let layer = v.layer else { continue }
            v.displayIfNeeded()
            let o = CGPoint(x: (p.frame.minX - s.frame.minX) * scale, y: (p.frame.minY - s.frame.minY) * scale)
            ctx.saveGState()
            ctx.translateBy(x: o.x, y: o.y)
            ctx.scaleBy(x: scale, y: scale)
            if glassy.contains(where: { $0 === p }) {
                // Glass does not render offscreen: stand in a dark fill for the blur.
                ctx.setFillColor(glass.cgColor)
                let r = CGRect(origin: .zero, size: p.frame.size)
                ctx.addPath(CGPath(roundedRect: r, cornerWidth: min(14, r.height / 2), cornerHeight: min(14, r.height / 2), transform: nil))
                ctx.fillPath()
            }
            layer.render(in: ctx)
            ctx.restoreGState()
        }
        guard let img = ctx.makeImage(), let data = NSBitmapImageRep(cgImage: img).representation(using: .png, properties: [:]) else { return }
        try? data.write(to: URL(fileURLWithPath: path))
        log("ink snapshot written")
    }
}
