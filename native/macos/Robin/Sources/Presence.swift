import AppKit

private func hex(_ v: UInt32, _ a: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat(v >> 16 & 255) / 255, green: CGFloat(v >> 8 & 255) / 255,
            blue: CGFloat(v & 255) / 255, alpha: a)
}

/// The visible identity: a small dark-glass capsule under the notch / menu bar.
@MainActor
final class PresenceMark {
    private let height: CGFloat = 30
    private let panel: NSPanel
    private let effect = NSVisualEffectView()
    private let border = NSView()
    private let content = NSView()
    private let dot = CALayer()
    private let arc = CAShapeLayer()
    private let label = NSTextField(labelWithString: "")
    private var shown = false
    private var screen: NSScreen?
    private var gen = 0
    private var currentLabel = ""
    private var state = "idle"
    /// The words of the current utterance (local display only), shown while listening.
    private var transcript = ""
    var panelForSnapshot: NSPanel { panel }
    /// The screen the mark is on (the answer card goes there too).
    var currentScreen: NSScreen? { screen ?? NSScreen.main }
    /// The follow-up window a bare "Robin." opened: what is said next is for Robin even without the wake word.
    private var wakeWindow = false
    /// While drawing: the label robind last sent ("Drawing…", "Drew 3 shapes"), and until when a turn's result stays
    /// up before heard words may replace it.
    private var drawingLabel = "Drawing\u{2026}"
    private var statusUntil = Date.distantPast
    private var heardGen = 0
    private var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    init() {
        panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 30, height: 30),
                        styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.level = .statusBar
        panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        panel.ignoresMouseEvents = true
        panel.hasShadow = false
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        // Excluded from screen capture always. The only exception is test mode (--audio-file) with ROBIN_PANEL_CAPTURABLE=1.
        let testMode = CommandLine.arguments.contains("--audio-file")
        panel.sharingType = (testMode && ProcessInfo.processInfo.environment["ROBIN_PANEL_CAPTURABLE"] == "1") ? .readOnly : panelSharing()
        panel.alphaValue = 0

        effect.material = .hudWindow
        effect.appearance = NSAppearance(named: .darkAqua)
        effect.state = .active
        effect.blendingMode = .behindWindow
        effect.wantsLayer = true
        effect.layer?.cornerRadius = height / 2
        effect.layer?.masksToBounds = true
        effect.autoresizingMask = [.width, .height]
        effect.frame = NSRect(x: 0, y: 0, width: 30, height: height)

        border.wantsLayer = true
        border.layer?.cornerRadius = height / 2
        border.layer?.borderWidth = 1
        border.layer?.borderColor = NSColor.white.withAlphaComponent(0.10).cgColor
        border.autoresizingMask = [.width, .height]
        border.frame = effect.bounds

        content.wantsLayer = true
        content.frame = effect.bounds
        dot.bounds = CGRect(x: 0, y: 0, width: 8, height: 8)
        dot.cornerRadius = 4
        content.layer?.addSublayer(dot)
        arc.bounds = CGRect(x: 0, y: 0, width: 18, height: 18)
        arc.path = {
            let p = CGMutablePath()
            p.addArc(center: CGPoint(x: 9, y: 9), radius: 7, startAngle: 0, endAngle: .pi * 1.5, clockwise: false)
            return p
        }()
        arc.fillColor = nil
        arc.strokeColor = hex(0x6FE3A0).cgColor
        arc.lineWidth = 1.5
        arc.lineCap = .round
        arc.isHidden = true
        content.layer?.addSublayer(arc)

        var font = NSFont.systemFont(ofSize: 13, weight: .medium)
        if let d = font.fontDescriptor.withDesign(.rounded), let f = NSFont(descriptor: d, size: 13) { font = f }
        label.font = font
        label.textColor = NSColor.white.withAlphaComponent(0.92)
        label.lineBreakMode = .byClipping
        label.isHidden = true
        content.addSubview(label)

        effect.addSubview(content)
        effect.addSubview(border)
        panel.contentView = effect
    }

    /// Live transcript of the current utterance. Shown while listening, and only for words meant for Robin: the
    /// utterance carries the wake word, or comes in the window a bare "Robin." opened. Room talk is never shown.
    func setTranscript(_ t: String) {
        if state == "drawing" {
            showHeard(t)
            return
        }
        transcript = (wakeWindow || PresenceMark.carriesWake(t)) ? t : ""
        if state == "listening" { apply(state: "listening", label: nil) }
    }

    /// From robind. While drawing, remembers the label to come back to after heard words.
    func fromDaemon(state: String, label: String?) {
        if state == "drawing", let l = label {
            drawingLabel = l
            // A turn's result ("Drew 3 shapes", "Nothing to draw yet") stays readable for a moment.
            statusUntil = (l.hasPrefix("Drew") || l.hasPrefix("Nothing") || l == "Board cleared") ? Date().addingTimeInterval(2.0) : .distantPast
        }
        heardGen += 1
        apply(state: state, label: label)
    }

    /// While drawing, the latest words heard show briefly, so people see Robin is listening. On this Mac only: the
    /// words are not stored or logged.
    private func showHeard(_ t: String) {
        let words = t.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !words.isEmpty, Date() >= statusUntil else { return }
        heardGen += 1
        let g = heardGen
        let tail = words.count <= 38 ? words : "\u{2026}" + String(words.suffix(37))
        apply(state: "drawing", label: "\u{201C}" + tail + "\u{201D}")
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.heardGen == g, self.state == "drawing" else { return }
                self.apply(state: "drawing", label: self.drawingLabel)
            }
        }
    }

    /// Same rule as robind (attention.rs): "Robin" (or "Hey/OK Robin") starts the first or the last sentence.
    static func carriesWake(_ t: String) -> Bool {
        let sentences = t.split(whereSeparator: { ".?!".contains($0) }).map(String.init)
            .filter { $0.contains(where: { $0.isLetter }) }
        func starts(_ s: String) -> Bool {
            var w = s.lowercased().split(whereSeparator: { !$0.isLetter }).map(String.init)
            if let f = w.first, ["hey", "ok", "okay"].contains(f) { w.removeFirst() }
            return w.first == "robin" || w.first == "robyn"
        }
        guard let first = sentences.first else { return false }
        return starts(first) || starts(sentences.last!)
    }

    private func transcriptTail() -> String {
        let t = transcript.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.count <= 48 ? t : "\u{2026}" + String(t.suffix(47))
    }

    func apply(state: String, label text: String?) {
        self.state = state
        if state == "listening" && text == "Listening\u{2026}" { wakeWindow = true }
        else if state != "listening" { wakeWindow = false }
        if state == "idle" { transcript = ""; hide(); return }
        let colorFor: [String: UInt32] = ["listening": 0xD7263D, "heard": 0xE9B949, "acting": 0x1F7A4D,
                                           "done": 0x2FB36A, "error": 0xD7263D,
                                           "drawing": 0x5B8DEF]  // drawing: calm blue, no pulse
        guard let c = colorFor[state] else { return }
        switch state {
        case "listening": currentLabel = transcriptTail()
        case "heard", "error": currentLabel = String((text ?? "").prefix(40))
        default: if let t = text { currentLabel = String(t.prefix(40)) }
        }
        let hasLabel = !currentLabel.isEmpty
        label.stringValue = currentLabel
        label.isHidden = !hasLabel
        label.textColor = state == "error" ? hex(0xFF8A8A) : NSColor.white.withAlphaComponent(0.92)

        var labelW: CGFloat = 0
        let lh: CGFloat = ceil(label.intrinsicContentSize.height)
        if hasLabel { labelW = ceil(label.intrinsicContentSize.width) }
        let w: CGFloat = hasLabel ? 10 + 8 + 8 + labelW + 14 : 30
        let dotX: CGFloat = hasLabel ? 14 : 15
        label.frame = NSRect(x: 26, y: (height - lh) / 2, width: labelW + 2, height: lh)
        content.frame = NSRect(x: 0, y: 0, width: w, height: height)

        CATransaction.begin()
        CATransaction.setAnimationDuration(0.15)
        dot.position = CGPoint(x: dotX, y: height / 2)
        dot.backgroundColor = hex(c).cgColor
        arc.position = dot.position
        arc.isHidden = state != "acting"
        CATransaction.commit()

        dot.removeAnimation(forKey: "pulse")
        arc.removeAnimation(forKey: "spin")
        if state == "listening" && !reduceMotion {
            let a = CABasicAnimation(keyPath: "opacity")
            a.fromValue = 0.5; a.toValue = 1.0; a.duration = 0.6
            a.autoreverses = true; a.repeatCount = .infinity
            a.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            dot.add(a, forKey: "pulse")
        }
        if state == "acting" && !reduceMotion {
            let a = CABasicAnimation(keyPath: "transform.rotation.z")
            a.fromValue = 0; a.toValue = -2 * Double.pi; a.duration = 0.9; a.repeatCount = .infinity
            arc.add(a, forKey: "spin")
        }
        show(width: w)
    }

    private func frame(width: CGFloat) -> NSRect {
        guard let s = screen ?? NSScreen.main else { return NSRect(x: 0, y: 0, width: width, height: height) }
        let top = s.safeAreaInsets.top > 0 ? s.frame.maxY - s.safeAreaInsets.top - 6 : s.visibleFrame.maxY - 6
        return NSRect(x: (s.frame.midX - width / 2).rounded(), y: top - height, width: width, height: height)
    }

    private func show(width: CGFloat) {
        gen += 1
        if !shown {
            shown = true
            let mouse = NSEvent.mouseLocation
            screen = NSScreen.screens.first { NSMouseInRect(mouse, $0.frame, false) } ?? NSScreen.main
            let target = frame(width: width)
            var start = target
            if !reduceMotion { start.origin.y += 4 }
            panel.setFrame(start, display: true)
            panel.alphaValue = 0
            panel.orderFrontRegardless()
            NSAnimationContext.runAnimationGroup { ctx in
                ctx.duration = 0.2
                ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
                panel.animator().alphaValue = 1
                panel.animator().setFrame(target, display: true)
            }
        } else {
            let target = frame(width: width)
            panel.orderFrontRegardless()
            NSAnimationContext.runAnimationGroup { ctx in
                ctx.duration = 0.18
                ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
                panel.animator().alphaValue = 1
                panel.animator().setFrame(target, display: true)
            }
        }
    }

    private func hide() {
        guard shown else { return }
        gen += 1
        let g = gen
        NSAnimationContext.runAnimationGroup({ ctx in
            ctx.duration = 0.25
            panel.animator().alphaValue = 0
        }, completionHandler: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.gen == g else { return }
                self.panel.orderOut(nil)
                self.shown = false
                self.dot.removeAllAnimations()
                self.arc.removeAllAnimations()
            }
        })
    }
}
