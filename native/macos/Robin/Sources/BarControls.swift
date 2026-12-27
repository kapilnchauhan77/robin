import AppKit

// The parts the command bar is drawn with. Looks follow the answer card and its buttons (Overlay.swift: `Card`,
// `ChoiceButton`): SF Rounded, dark glass, white pills. No second style.

/// SF Rounded, as the mark and the card have it.
func barFont(_ size: CGFloat, _ weight: NSFont.Weight = .medium) -> NSFont {
    let f = NSFont.systemFont(ofSize: size, weight: weight)
    if let d = f.fontDescriptor.withDesign(.rounded), let r = NSFont(descriptor: d, size: size) { return r }
    return f
}

/// Secondary text on the glass: white at 66%, the value `Look.quiet` has in the dark (SettingsRows.swift).
let barQuiet = NSColor.white.withAlphaComponent(0.66)

/// A button of the bar that the keyboard can reach: Tab moves to it, Space or Return presses it. A pill (E7 to E10) holds a
/// `ChoiceButton`, so it looks and clicks like the buttons of the cards. The others (microphone, model, history,
/// minimise) draw themselves in the secondary pill's colours. A click never takes the keyboard from the user's app.
@MainActor
final class BarButton: NSView {
    enum Kind: Equatable {
        case pill(String, primary: Bool)
        case glyph(String)
        case model(String)
    }

    private(set) var kind: Kind
    var onClick: (() -> Void)?
    /// What VoiceOver says. For a glyph it is also the tooltip.
    var name: String { didSet { setAccessibilityLabel(name); if case .glyph = kind { toolTip = name } } }
    /// A glyph that is switched on: the microphone while it listens.
    var on = false { didSet { needsDisplay = true; setAccessibilityValue(on ? "on" : "off") } }
    private var hover = false
    private var pill: ChoiceButton?

    init(_ kind: Kind, name: String) {
        self.kind = kind
        self.name = name
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        setAccessibilityLabel(name)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
        if case .pill = kind { rebuildPill() }
        if case .glyph = kind { toolTip = name }
    }
    required init?(coder: NSCoder) { fatalError() }

    private func rebuildPill() {
        pill?.removeFromSuperview()
        guard case .pill(let t, let primary) = kind else { return }
        let p = ChoiceButton(title: t, primary: primary, size: NSSize(width: BarButton.width(kind), height: 28))
        p.onClick = { [weak self] in self?.onClick?() }
        p.setAccessibilityElement(false)
        addSubview(p)
        pill = p
        needsLayout = true
    }

    func set(_ k: Kind) {
        guard k != kind else { return }
        kind = k
        rebuildPill()
        needsDisplay = true
    }

    static func width(_ k: Kind) -> CGFloat {
        switch k {
        case .pill(let t, _): return ChoiceButton.width(t)
        case .glyph: return 28
        case .model(let t): return ceil((t as NSString).size(withAttributes: [.font: barFont(13, .semibold)]).width) + 14 + 12 + 14 + 6
        }
    }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var needsPanelToBecomeKey: Bool { false }
    override func layout() {
        super.layout()
        pill?.frame = bounds
    }
    override func mouseEntered(with event: NSEvent) { hover = true; needsDisplay = true }
    override func mouseExited(with event: NSEvent) { hover = false; needsDisplay = true }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {
        if case .pill = kind { return }
        if bounds.contains(convert(event.locationInWindow, from: nil)) { onClick?() }
    }
    override func keyDown(with event: NSEvent) {
        if [36, 49, 76].contains(event.keyCode), !event.isARepeat { onClick?() } else { super.keyDown(with: event) }
    }
    override func becomeFirstResponder() -> Bool { needsDisplay = true; return true }
    override func resignFirstResponder() -> Bool { needsDisplay = true; return true }
    override func accessibilityPerformPress() -> Bool { onClick?(); return onClick != nil }
    override var focusRingMaskBounds: NSRect { bounds }
    override func drawFocusRingMask() { NSBezierPath(roundedRect: bounds, xRadius: bounds.height / 2, yRadius: bounds.height / 2).fill() }

    override func draw(_ dirty: NSRect) {
        if window?.firstResponder === self {
            let ring = NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: bounds.height / 2, yRadius: bounds.height / 2)
            NSColor.white.withAlphaComponent(0.9).setStroke()
            ring.lineWidth = 2
            ring.stroke()
        }
        switch kind {
        case .pill: return
        case .glyph(let symbol):
            if on || hover {
                NSColor.white.withAlphaComponent(on ? 0.22 : 0.12).setFill()
                NSBezierPath(ovalIn: bounds.insetBy(dx: 2, dy: 2)).fill()
            }
            if let img = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 13, weight: .semibold)) {
                let tinted = img.tinted(NSColor.white.withAlphaComponent(0.92))
                let s = tinted.size
                tinted.draw(in: NSRect(x: (bounds.width - s.width) / 2, y: (bounds.height - s.height) / 2, width: s.width, height: s.height))
            }
        case .model(let title):
            let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: bounds.height / 2, yRadius: bounds.height / 2)
            NSColor.white.withAlphaComponent(hover ? 0.20 : 0.10).setFill()
            path.fill()
            NSColor.white.withAlphaComponent(0.14).setStroke()
            path.lineWidth = 1
            path.stroke()
            let attrs: [NSAttributedString.Key: Any] = [.font: barFont(13, .semibold), .foregroundColor: NSColor.white.withAlphaComponent(0.92)]
            let sz = (title as NSString).size(withAttributes: attrs)
            (title as NSString).draw(at: NSPoint(x: 14, y: (bounds.height - sz.height) / 2), withAttributes: attrs)
            if let chev = NSImage(systemSymbolName: "chevron.up.chevron.down", accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 8, weight: .semibold)) {
                let t = chev.tinted(NSColor.white.withAlphaComponent(0.8))
                t.draw(in: NSRect(x: bounds.width - 12 - t.size.width, y: (bounds.height - t.size.height) / 2, width: t.size.width, height: t.size.height))
            }
        }
    }
}

extension NSImage {
    /// A symbol in one colour, drawn now (symbols are templates, and the bar's glass is always dark).
    func tinted(_ c: NSColor) -> NSImage {
        let out = NSImage(size: size, flipped: false) { r in
            self.draw(in: r)
            c.setFill()
            r.fill(using: .sourceIn)
            return true
        }
        return out
    }
}

/// The field editor of the bar's text field. What comes in from the clipboard or a drop is plain text and carries a grey
/// background and a mark, which stays with the words while the user edits around them. `pastedRanges` reads the marks back
/// as the `pasted` ranges of `typed`, in Unicode scalars.
@MainActor
final class BarFieldEditor: NSTextView {
    static let mark = NSAttributedString.Key("robin.pasted")
    static let grey = NSColor.white.withAlphaComponent(0.22)
    var reviewDraft: ReviewDictationDraft?

    func markReviewSuffix() {
        guard let draft = reviewDraft, draft.matchesSuffix(in: string) else { return }
        let range = NSRange(location: string.utf16.count - draft.suffix.utf16.count, length: draft.suffix.utf16.count)
        textStorage?.addAttributes([Self.mark: true, .backgroundColor: Self.grey], range: range)
    }

    override func shouldChangeText(in affectedCharRange: NSRange, replacementString: String?) -> Bool {
        guard reviewDraft?.permitsEdit(in: string, range: affectedCharRange) != false else { return false }
        return super.shouldChangeText(in: affectedCharRange, replacementString: replacementString)
    }

    override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        if let reviewDraft {
            let range = replacementRange.location == NSNotFound
                ? (hasMarkedText() ? markedRange() : self.selectedRange()) : replacementRange
            guard reviewDraft.permitsEdit(in: self.string, range: range) else { return }
        }
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
    }

    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] { [.string] }
    override var acceptableDragTypes: [NSPasteboard.PasteboardType] { [.string] }

    override func readSelection(from pboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        guard reviewDraft == nil, type == .string, let s = pboard.string(forType: .string), !s.isEmpty else { return false }
        // One line: a line break of the clipboard is a space (Return would send).
        let line = s.replacingOccurrences(of: "\r\n", with: " ").replacingOccurrences(of: "\n", with: " ").replacingOccurrences(of: "\r", with: " ")
        let at = selectedRange()
        guard shouldChangeText(in: at, replacementString: line) else { return false }
        let marked = NSAttributedString(string: line, attributes: [.font: font ?? barFont(14), .foregroundColor: NSColor.white.withAlphaComponent(0.95),
                                                                    BarFieldEditor.mark: true, .backgroundColor: BarFieldEditor.grey])
        textStorage?.replaceCharacters(in: at, with: marked)
        setSelectedRange(NSRange(location: at.location + (line as NSString).length, length: 0))
        didChangeText()
        return true
    }

    /// Typing next to pasted words is not pasted.
    override func insertText(_ string: Any, replacementRange: NSRange) {
        typingAttributes = [.font: font ?? barFont(14), .foregroundColor: NSColor.white.withAlphaComponent(0.95)]
        super.insertText(string, replacementRange: replacementRange)
    }

    /// `[start, end)` of each marked run, counted in Unicode scalars of the whole text.
    var pastedRanges: [Range<Int>] {
        guard let storage = textStorage else { return [] }
        let text = storage.string as NSString
        var out: [Range<Int>] = []
        storage.enumerateAttribute(BarFieldEditor.mark, in: NSRange(location: 0, length: storage.length)) { v, r, _ in
            guard v != nil else { return }
            let a = text.substring(to: r.location).unicodeScalars.count
            let n = text.substring(with: r).unicodeScalars.count
            if n > 0 { out.append(a..<(a + n)) }
        }
        return out
    }
}

/// The panel of the bar. It takes the keyboard without making Robin the front app (`.nonactivatingPanel`), and only
/// when asked: by the shortcut, the menu, or a click in the field (`becomesKeyOnlyIfNeeded`). It answers to Return like
/// a card does (`AnswersCard`), which keeps the Return that sends words from pressing an OK card.
class BarPanel: NSPanel, AnswersCard {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
    /// Command-comma and Command-D, which the settings window's menu does not give to the bar (SettingsWindow.swift).
    var onKeyEquivalent: ((NSEvent) -> Bool)?

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown, onKeyEquivalent?(event) == true { return true }
        return super.performKeyEquivalent(with: event)
    }
}

/// The icon of the menu bar while a task runs: the same shape with a dot at its top right, as a template image.
enum MenuIcon {
    static func withDot(_ base: NSImage) -> NSImage {
        let out = NSImage(size: base.size, flipped: false) { r in
            base.draw(in: r)
            // A ring is cut out round the dot so that it reads on the shape.
            NSGraphicsContext.current?.compositingOperation = .clear
            NSBezierPath(ovalIn: NSRect(x: r.maxX - 9, y: r.maxY - 9, width: 9, height: 9)).fill()
            NSGraphicsContext.current?.compositingOperation = .sourceOver
            NSColor.black.setFill()
            NSBezierPath(ovalIn: NSRect(x: r.maxX - 7.5, y: r.maxY - 7.5, width: 6, height: 6)).fill()
            return true
        }
        out.isTemplate = true
        return out
    }
}

/// The glass of the bar. A press on the glass itself, where no control is, and a pull along the display move the bar. The
/// controls, the field and the history take their own presses, so a pull never starts on them and text stays selectable.
@MainActor
final class BarGlass: NSVisualEffectView {
    enum Phase { case down, moved, up }
    /// The phase and the pointer's x in screen coordinates.
    var onPull: ((Phase, CGFloat) -> Void)?

    override var mouseDownCanMoveWindow: Bool { false }
    /// The first press works even when the bar's window is not the key one: it never becomes it for this.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { onPull?(.down, screenX(event)) }
    override func mouseDragged(with event: NSEvent) { onPull?(.moved, screenX(event)) }
    override func mouseUp(with event: NSEvent) { onPull?(.up, screenX(event)) }

    private func screenX(_ e: NSEvent) -> CGFloat { window?.convertPoint(toScreen: e.locationInWindow).x ?? e.locationInWindow.x }
}

/// The model menu of the bar and of the menu bar: one list and one set of words. A row that is not ready is greyed with its reason.
@MainActor
enum ModelMenu {
    static let title = "Model for tasks"

    /// `menu` holds the heading and the rows and nothing else. It never enables an item by itself: a row that is not ready stays grey.
    static func fill(_ menu: NSMenu, rows: [BarPick], picked: String?, target: AnyObject, action: Selector) {
        menu.autoenablesItems = false
        menu.removeAllItems()
        for item in items(rows: rows, picked: picked, target: target, action: action) { menu.addItem(item) }
    }

    /// The heading and a row for each choice. `action` gets the item, whose `representedObject` is the value ("" for Automatic).
    static func items(rows: [BarPick], picked: String?, target: AnyObject, action: Selector) -> [NSMenuItem] {
        var out = [NSMenuItem.sectionHeader(title: title)]
        for r in rows {
            let item = NSMenuItem(title: r.name, action: action, keyEquivalent: "")
            item.target = target
            item.representedObject = r.value ?? ""
            item.state = r.value == picked ? .on : .off
            item.isEnabled = r.ready
            let second = r.ready ? r.note : (r.reason ?? "")
            let s = NSMutableAttributedString(string: r.name, attributes: [.font: NSFont.menuFont(ofSize: 0)])
            if !second.isEmpty {
                s.append(NSAttributedString(string: "\n" + second, attributes: [.font: NSFont.menuFont(ofSize: 11), .foregroundColor: NSColor.secondaryLabelColor]))
            }
            item.attributedTitle = s
            out.append(item)
        }
        return out
    }
}
