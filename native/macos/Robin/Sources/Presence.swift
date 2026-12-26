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
    private let effect = DropEffectView()
    private let border = NSView()
    private let content = NSView()
    private let dot = CALayer()
    private let arc = CAShapeLayer()
    private let label = NSTextField(labelWithString: "")
    private var shown = false
    private var screen: NSScreen?
    private var lastWidth: CGFloat = 30
    private var gen = 0
    private var currentLabel = ""
    private var state = "idle"
    /// The words of the current utterance (local display only), shown while listening.
    private var transcript = ""
    var panelForSnapshot: NSPanel { panel }
    /// The open command bar is the mark: it shows the same states, so the mark steps aside while it is open.
    var covered = false {
        didSet {
            guard covered != oldValue else { return }
            defer { syncLevel() }
            if covered {
                gen += 1
                panel.orderOut(nil)
                panel.alphaValue = 0
                shown = false
            } else if state != "idle" || ambientRest {
                // Heard and error keep their words only in the label that apply gets: hand them back, or the bar's
                // closing would erase them. Listening, acting, drawing and drop rebuild or keep theirs.
                apply(state: state, label: state == "heard" || state == "error" ? currentLabel : nil)
            }
        }
    }
    /// Step and time of a task that the user minimised the bar over: "Step 3 \u{00B7} 0:12". Only while the mark is working.
    var tail: String? {
        didSet { if tail != oldValue && state == "acting" && !covered { apply(state: state, label: nil) } }
    }
    /// P6 drag-in: files or text dropped on the mark, as the `dropped` message for robind (the app sends it).
    var onDrop: (([String: Any]) -> Void)?
    private var dragMonitor: Any?
    private var dragDownCount = 0
    private var dropArmed = false
    private var dropToken = 0
    /// What the mark showed before "Got it".
    private var beforeDrop = (state: "idle", label: "", wake: false)
    /// The screen the mark is on (the answer card goes there too).
    var currentScreen: NSScreen? { attached ?? NSScreen.main }
    /// `screen` as it is now, nil when unplugged. By display: after a change the old NSScreen keeps its old frame.
    private var attached: NSScreen? {
        screen.flatMap { o in NSScreen.screens.first { Coords.displayID($0) == Coords.displayID(o) } }
    }
    /// Displays were added, removed or rearranged, and the mark is in its new place.
    var onScreensChanged: (() -> Void)?
    /// Robin is on something the user asked for.
    var isBusy: Bool { ["acting", "heard", "drawing"].contains(state) }
    /// The follow-up window a bare "Robin." opened: what is said next is for Robin even without the wake word.
    private var wakeWindow = false
    /// While drawing: the label robind last sent ("Drawing…", "Drew 3 shapes"), and until when a turn's result stays
    /// up before heard words may replace it.
    private var drawingLabel = "Drawing\u{2026}"
    private var statusUntil = Date.distantPast
    private var heardGen = 0
    private let reduceMotion: () -> Bool
    /// Where along the top of the display the mark sits: where the bar was left.
    var anchor: () -> BarAnchor = { .center }
    /// Somebody needs the microphone's level (true), or no longer does: the dot of a listening mark.
    var onWantsLevel: (Bool) -> Void = { _ in }
    private var wantsLevel = false

    /// Where the pointer is, to pick the display the mark appears on.
    private let pointer: () -> NSPoint

    /// `panel`, `pointer` and `watchDrags` are for tests: a panel that is never ordered onto a screen, a pointer that is
    /// somewhere set, and no global mouse monitor. The app calls `PresenceMark()`.
    init(panel given: NSPanel? = nil, pointer: @escaping () -> NSPoint = { NSEvent.mouseLocation }, watchDrags: Bool = true,
         reduceMotion: @escaping () -> Bool = { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }) {
        self.pointer = pointer
        self.reduceMotion = reduceMotion
        self.panel = given ?? NSPanel(contentRect: NSRect(x: 0, y: 0, width: 30, height: 30),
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
        setUpDrops(monitor: watchDrags)
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if self.shown && (self.state != "idle" || self.ambientRest) { self.show(width: self.lastWidth) }
                self.onScreensChanged?()
            }
        }
    }

    // MARK: drag in (P6)

    /// The mark ignores the mouse, and is hidden while idle, so it cannot receive a drop by itself. A global monitor
    /// (mouse events need no permission) notices a drag of files or text that starts in another app. While one is under
    /// way the mark shows "Drop here" and takes mouse events, and it goes back to click-through when the drag ends.
    private func setUpDrops(monitor: Bool) {
        effect.registerForDraggedTypes([.fileURL, .URL, .string])
        effect.onEnter = { [weak self] in self?.border.layer?.borderColor = NSColor.white.withAlphaComponent(0.65).cgColor }
        effect.onExit = { [weak self] in self?.border.layer?.borderColor = NSColor.white.withAlphaComponent(0.10).cgColor }
        effect.onDrop = { [weak self] pb in self?.accept(pb) ?? false }
        guard monitor else { return }
        dragMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .leftMouseDragged, .leftMouseUp]) { [weak self] e in
            let t = e.type
            MainActor.assumeIsolated { self?.mouse(t) }
        }
    }

    private func mouse(_ t: NSEvent.EventType) {
        let pb = NSPasteboard(name: .drag)
        switch t {
        case .leftMouseDown:
            dragDownCount = pb.changeCount
            if dropArmed { disarmDrops() }
        case .leftMouseDragged:
            // Most drags select text or move a window. They leave the drag pasteboard as it was.
            guard !dropArmed, pb.changeCount != dragDownCount else { return }
            let holds = pb.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) || pb.types?.contains(.string) == true
            if holds { armDrops() }
        case .leftMouseUp:
            // The drop lands first, then this runs.
            if dropArmed { DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self] in MainActor.assumeIsolated { self?.disarmDrops() } } }
        default: break
        }
    }

    private func armDrops() {
        dropArmed = true
        panel.ignoresMouseEvents = false
        if state == "idle" { apply(state: "drop", label: "Drop here") }
        // Safety net if no mouse-up reaches the monitor: the button is up, so the drag is over.
        func poll() {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, self.dropArmed else { return }
                    if NSEvent.pressedMouseButtons & 1 == 0 { self.disarmDrops() } else { poll() }
                }
            }
        }
        poll()
    }

    private func disarmDrops() {
        guard dropArmed else { return }
        dropArmed = false
        panel.ignoresMouseEvents = true
        border.layer?.borderColor = NSColor.white.withAlphaComponent(0.10).cgColor
        if state == "drop" { apply(state: "idle", label: nil) }
    }

    /// Files win over text. Only paths and the text itself are sent, nothing is read from the files and nothing is logged.
    nonisolated static func dropPayload(_ pb: NSPasteboard) -> [String: Any]? {
        let urls = (pb.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL]) ?? []
        let paths = urls.map { $0.standardizedFileURL.path }.filter { FileManager.default.fileExists(atPath: $0) }
        if !paths.isEmpty { return ["type": "dropped", "kind": "files", "paths": Array(paths.prefix(20)), "t": nowMs()] }
        if let t = pb.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty {
            return ["type": "dropped", "kind": "text", "text": String(t.prefix(20_000)), "t": nowMs()]
        }
        return nil
    }

    private func accept(_ pb: NSPasteboard) -> Bool {
        guard let m = PresenceMark.dropPayload(pb) else { return false }
        log("dropped kind=\(m["kind"] as? String ?? "") count=\((m["paths"] as? [String])?.count ?? 1)")
        onDrop?(m)
        if !(state == "heard" && currentLabel == "Got it") { beforeDrop = (state, currentLabel, wakeWindow) }
        apply(state: "heard", label: "Got it")
        dropToken += 1
        let tok = dropToken
        // robind sends no presence for a drop: unless it sent one for something else, the mark goes back to what it was.
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.8) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.dropToken == tok, self.state == "heard", self.currentLabel == "Got it" else { return }
                let b = self.beforeDrop
                let (s, l) = PresenceMark.afterDrop(state: b.state, label: b.label, wake: b.wake, drawing: self.drawingLabel, paused: self.paused)
                self.apply(state: s, label: l)
            }
        }
        disarmDrops()
        return true
    }

    /// What the mark shows once "Got it" is over, from what it showed before the drop.
    nonisolated static func afterDrop(state: String, label: String, wake: Bool, drawing: String, paused: Bool) -> (String, String?) {
        switch state {
        case "idle", "drop": return ("idle", nil)
        case "listening": return paused ? ("idle", nil) : (state, wake ? "Listening\u{2026}" : nil)
        case "drawing": return (state, drawing)  // not the words heard back then
        default: return (state, label)
        }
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

    /// Listening is paused: the mark never says "listening". robind may still think so, since the final of the utterance
    /// dropped by the pause never reaches it.
    var paused = false {
        didSet { if paused && state == "listening" { apply(state: "idle", label: nil) } }
    }

    /// From robind. While drawing, remembers the label to come back to after heard words.
    func fromDaemon(state: String, label: String?) {
        if state == "drawing", let l = label {
            drawingLabel = l
            // A turn's result ("Drew 3 shapes", "Nothing to draw yet") stays readable for a moment.
            statusUntil = (l.hasPrefix("Drew") || l.hasPrefix("Nothing") || l == "Board cleared") ? Date().addingTimeInterval(2.0) : .distantPast
        }
        heardGen += 1
        apply(state: paused && state == "listening" ? "idle" : state, label: label)
    }

    /// The error `label` is solved: the mark goes, unless it shows something else by now.
    func clearError(_ label: String) {
        if state == "error" && currentLabel == label { apply(state: "idle", label: nil) }
        if beforeDrop.state == "error" && beforeDrop.label == label { beforeDrop.state = "idle" }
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

    /// P5 ambient help is on: when idle, the mark rests as a dim, still listening dot instead of hiding.
    private var ambientRest = false
    /// The mark is that dim dot now.
    private var isResting = false

    func setAmbient(_ on: Bool) {
        ambientRest = on
        if state == "idle" { apply(state: "idle", label: nil) }
    }

    func apply(state: String, label text: String?) {
        self.state = state
        if state == "listening" && text == "Listening\u{2026}" { wakeWindow = true }
        else if state != "listening" { wakeWindow = false }
        let resting = state == "idle" && ambientRest
        let wasResting = isResting
        isResting = resting
        if state == "idle" && !resting { transcript = ""; dot.opacity = 1; hide(); syncLevel(); return }
        if resting { transcript = "" }
        let colorFor: [String: UInt32] = ["listening": 0xD7263D, "heard": 0xE9B949, "acting": 0x1F7A4D,
                                           "done": 0x2FB36A, "error": 0xD7263D,
                                           "drawing": 0x5B8DEF,  // drawing: calm blue, no pulse
                                           "drop": 0x5B8DEF]     // a drag of files or text is under way (P6)
        guard let c = colorFor[resting ? "listening" : state] else { return }
        dot.opacity = resting ? 0.45 : 1
        switch state {
        case "idle": currentLabel = ""
        case "listening": currentLabel = transcriptTail()
        case "heard", "error": currentLabel = String((text ?? "").prefix(40))
        default: if let t = text { currentLabel = String(t.prefix(40)) }
        }
        let shownLabel = [currentLabel, state == "acting" ? tail ?? "" : ""].filter { !$0.isEmpty }.joined(separator: " \u{00B7} ")
        let hasLabel = !shownLabel.isEmpty
        label.stringValue = shownLabel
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
        if state == "listening" && !reduceMotion() {
            let a = CABasicAnimation(keyPath: "opacity")
            a.fromValue = 0.5; a.toValue = 1.0; a.duration = 0.6
            a.autoreverses = true; a.repeatCount = .infinity
            a.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            dot.add(a, forKey: "pulse")
        }
        if state == "acting" && !reduceMotion() {
            let a = CABasicAnimation(keyPath: "transform.rotation.z")
            a.fromValue = 0; a.toValue = -2 * Double.pi; a.duration = 0.9; a.repeatCount = .infinity
            arc.add(a, forKey: "spin")
        }
        show(width: w, pickScreen: wasResting && !resting)
        syncLevel()
    }

    // MARK: sound level

    /// The listening dot is on screen: Robin hears the user's words and the bar is not covering the mark.
    private func syncLevel() {
        let want = state == "listening" && !covered
        guard want != wantsLevel else { return }
        wantsLevel = want
        if !want { dot.transform = CATransform3DIdentity }
        onWantsLevel(want)
    }

    /// The microphone's level, 0 to 1, about 15 times a second, while `onWantsLevel(true)` stands.
    func level(_ v: Float) {
        guard wantsLevel else { return }
        let s = MicDot.scale(level: v, reduceMotion: reduceMotion())
        CATransaction.begin()
        CATransaction.setAnimationDuration(0.07)
        dot.transform = CATransform3DMakeScale(s, s, 1)
        CATransaction.commit()
    }

    /// The size of the dot, for the tests: 1 is its own.
    var dotScale: CGFloat { dot.transform.m11 }
    var isListeningToLevel: Bool { wantsLevel }

    /// The top edge of the mark on a display: under the notch or the menu bar. The command bar opens at the same edge.
    static func top(of s: NSScreen) -> CGFloat { BarScreen(s).top }

    private func frame(width: CGFloat) -> NSRect {
        guard let s = screen ?? NSScreen.main else { return NSRect(x: 0, y: 0, width: width, height: height) }
        let g = BarScreen(s)
        return NSRect(x: BarPlace.x(anchor(), width: width, on: g), y: g.top - height, width: width, height: height)
    }

    /// The display with the pointer, or the main one when it is in none.
    private func pointerScreen() -> NSScreen? {
        let all = NSScreen.screens
        return BarPlace.screen(at: pointer(), in: all.map(\.frame)).map { all[$0] } ?? NSScreen.main
    }

    /// Follow the pointer when opening from idle. Keep an active task on its current display.
    func followPointer() {
        guard !shown || isResting else { return }
        screen = pointerScreen()
    }

    /// The mark goes to the display with the pointer when it appears or wakes from resting, or when its own is gone.
    private func show(width: CGFloat, pickScreen: Bool = false) {
        if covered { lastWidth = width; return }
        gen += 1
        let old = screen
        screen = attached
        lastWidth = width
        if !shown || pickScreen || screen == nil {
            screen = pointerScreen()
        }
        // Another display: appear there, do not fly across.
        if !shown || screen.map(Coords.displayID) != old.map(Coords.displayID) {
            shown = true
            let target = frame(width: width)
            var start = target
            if !reduceMotion() { start.origin.y += 4 }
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

extension BarScreen {
    init(_ s: NSScreen) { self.init(frame: s.frame, visible: s.visibleFrame, topInset: s.safeAreaInsets.top) }
}

/// The mark's background view. Takes files and text dropped on it (see PresenceMark.setUpDrops).
@MainActor
final class DropEffectView: NSVisualEffectView {
    var onEnter: (() -> Void)?
    var onExit: (() -> Void)?
    var onDrop: ((NSPasteboard) -> Bool)?
    override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation { onEnter?(); return .copy }
    override func draggingExited(_ sender: (any NSDraggingInfo)?) { onExit?() }
    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool { onDrop?(sender.draggingPasteboard) ?? false }
}
