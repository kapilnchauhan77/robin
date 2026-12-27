import AppKit
import Carbon.HIToolbox

// The command bar (docs/ui.md 3 and docs/PROTOCOL.md `typed`, `task`, `bar`, `task_state`). The mark becomes the bar: one
// shortcut opens it where the mark sits, and it closes back into the mark. It never takes the keyboard by itself.

/// A row of the model picker (E6), from robind's `choices`.
struct BarPick: Equatable {
    var value: String?
    var name: String
    var note: String
    var group: String
    var ready: Bool
    /// Why it can't be picked, as a sentence part ("Claude is signed out"). nil when it is ready.
    var reason: String?

    /// The rows that can be picked for a role: tasks (`hands`) unless it says another.
    static func rows(_ choices: [SettingsState.Choice], for role: String = "hands") -> [BarPick] {
        choices.filter { $0.roles.contains(role) }.map {
            BarPick(value: $0.value, name: $0.name, note: $0.note, group: $0.group, ready: $0.ready, reason: $0.ready ? nil : BarPick.whyNot($0))
        }
    }

    /// The same words as the AI rows of the Status tab (`AIState.reason`), or a provider's code.
    static func whyNot(_ c: SettingsState.Choice) -> String {
        let who = c.group.isEmpty ? c.name : c.group
        if let w = c.why, let state = AIState(rawValue: w), let a = AIName.allCases.first(where: { $0.title == c.group }), let r = state.reason(a) { return r }
        switch c.why {
        case "no_key": return "\(who) needs a key"
        case "bad_key": return "\(who) refused the key"
        case "not_approved": return "\(who) isn\u{2019}t allowed yet"
        case "no_credit": return "\(who) has no credit left"
        case "limit": return "\(who) is at its limit"
        case "offline": return "No connection to \(who)"
        case "not_running": return "\(who) isn\u{2019}t running"
        case "overloaded": return "\(who) is busy"
        default: return "\(who) isn\u{2019}t ready"
        }
    }

    /// What the button says: the row of the pick, else the name behind its slash. "Automatic" for none.
    static func title(of value: String?, in rows: [BarPick]) -> String {
        guard let value else { return rows.first { $0.value == nil }?.name ?? "Automatic" }
        if let r = rows.first(where: { $0.value == value }) { return r.name }
        return String(value.split(separator: "/", maxSplits: 1).last ?? Substring(value))
    }
}

/// What the bar asks of the settings.
struct BarPicker {
    var rows: () -> [BarPick] = { [] }
    var picked: () -> String? = { nil }
    var pick: (String?) -> Void = { _ in }
}

/// The two keys of the bar that work in every app: the shortcut, and a key to hold while talking.
@MainActor
protocol GlobalKeys: AnyObject {
    var onPress: (BarKey, Double) -> Void { get set }
    var onRelease: (BarKey, Double) -> Void { get set }
    /// nil takes the key off. False: macOS refused it (another app has it), and the key that was set stays.
    func set(_ s: Shortcut?, for slot: BarKey) -> Bool
}

enum BarKey { case open, talk }

/// Carbon hot keys, which need no permission. One handler for both keys. EscKey's handler (Overlay.swift) is told apart by id.
@MainActor
final class CarbonKeys: GlobalKeys {
    nonisolated(unsafe) private static var target: CarbonKeys?
    var onPress: (BarKey, Double) -> Void = { _, _ in }
    var onRelease: (BarKey, Double) -> Void = { _, _ in }
    private var refs: [BarKey: (ref: EventHotKeyRef, id: UInt32)] = [:]
    private var nextID: UInt32 = 1  // EscKey owns 1. Each new binding gets its own id.
    private var installed = false

    func set(_ s: Shortcut?, for slot: BarKey) -> Bool {
        install()
        guard let s else {
            if let r = refs.removeValue(forKey: slot) { UnregisterEventHotKey(r.ref) }
            return true
        }
        nextID += 1
        var ref: EventHotKeyRef?
        let rc = RegisterEventHotKey(UInt32(s.keyCode), s.carbonModifiers, EventHotKeyID(signature: OSType(0x524F_424E), id: nextID),
                                     GetApplicationEventTarget(), 0, &ref)
        guard rc == noErr, let ref else {
            log("hot key \(slot) unavailable (\(rc))")
            return false
        }
        if let old = refs[slot] { UnregisterEventHotKey(old.ref) }
        refs[slot] = (ref, nextID)
        return true
    }

    private func install() {
        guard !installed else { return }
        installed = true
        CarbonKeys.target = self
        var specs = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                     EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
        InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
            var id = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
            // Esc is EscKey's, with id 1.
            guard id.signature == OSType(0x524F_424E), id.id > 1 else { return OSStatus(eventNotHandledErr) }
            let registration = id.id
            let pressed = GetEventKind(event) == UInt32(kEventHotKeyPressed)
            let time = nowMs() - (GetCurrentEventTime() - GetEventTime(event)) * 1000
            DispatchQueue.main.async {
                guard let keys = CarbonKeys.target, let slot = keys.refs.first(where: { $0.value.id == registration })?.key else { return }
                if pressed { keys.onPress(slot, time) } else { keys.onRelease(slot, time) }
            }
            return noErr
        }, 2, &specs, nil, nil)
    }
}

/// Owns physical key bindings independently of the panel and the bar's microphone button.
@MainActor
final class BarShortcuts {
    enum KeyResult: Equatable { case on, refused, notKeys }
    private let keys: GlobalKeys
    private let link: BarLink
    private var applied: [BarKey: String] = [:]
    private var talkDown = false
    var open: () -> Void

    init(keys: GlobalKeys, link: BarLink, open: @escaping () -> Void) {
        self.keys = keys
        self.link = link
        self.open = open
        keys.onPress = { [weak self] slot, time in self?.press(slot, at: time) }
        keys.onRelease = { [weak self] slot, time in self?.release(slot, at: time) }
    }

    func apply(_ slot: BarKey, _ text: String?) -> KeyResult {
        let text = text ?? ""
        if applied[slot] == text { return .on }
        let shortcut = Shortcut(text)
        guard shortcut != nil || text.isEmpty else { return .notKeys }
        guard keys.set(shortcut, for: slot) else { return .refused }
        applied[slot] = text
        if slot == .talk {
            talkDown = false
            link.onTalkKey(.cancel)
        }
        return .on
    }

    var openKey: Shortcut? { applied[.open].flatMap(Shortcut.init) }

    private func press(_ slot: BarKey, at time: Double) {
        switch slot {
        case .open:
            open()
        case .talk:
            guard applied[.talk]?.isEmpty == false, !talkDown else { return }
            talkDown = true
            link.onTalkKey(.press(time))
        }
    }

    private func release(_ slot: BarKey, at time: Double) {
        guard slot == .talk, talkDown else { return }
        talkDown = false
        link.onTalkKey(.release(time))
    }
}

/// The bar: its window, and what robind and the keys make it do.
@MainActor
final class BarController: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    enum Mode: Equatable { case closed, open, minimised }

    // MARK: what it works with
    private let link: BarLink
    private let shortcuts: BarShortcuts
    var picker = BarPicker()
    /// "Settings…" of the model menu, of a failed task, and Command-comma.
    var openSettings: () -> Void = {}
    /// The display the mark is on.
    var screen: () -> NSScreen? = { NSScreen.main }
    /// That display as the place of the bar needs it. The tests bring a made-up one.
    var geometry: (() -> BarScreen?)?
    /// The bar opens where the pointer is: the mark goes to that display first, unless it shows something.
    var beforeOpen: () -> Void = {}
    /// Somebody needs the microphone's level (true), or no longer does (false): the dot of a listening bar.
    var onWantsLevel: (Bool) -> Void = { _ in }
    /// The height or the presence of the bar changed: cards under it move.
    var onFrame: () -> Void = {}
    /// The mark covered by an open bar, and what it says while the bar is minimised.
    var onCover: (Bool) -> Void = { _ in }
    var onTail: (String?) -> Void = { _ in }
    /// A task started or ended (the menu item "Stop task").
    var onRunning: (Bool) -> Void = { _ in }
    private let now: () -> Date
    private let reduceMotion: () -> Bool
    /// Where the anchor is kept. nil: nowhere (a test run keeps no preference of the user's).
    private let defaults: UserDefaults?
    /// Where the bar sits along the top of the display.
    private(set) var anchor: BarAnchor

    // MARK: state
    private(set) var mode = Mode.closed
    private(set) var task: TaskState?
    private var taskAt = Date()
    /// The end of the task was shown and has gone from the bar.
    private var endGone = false
    private var heard: (text: String, stage: HeardWords.Stage)?
    private(set) var hasKeyboard = false
    private var escArmedAt: Date?
    private(set) var reconnecting = false
    private(set) var history = BarHistory()
    private var taskId: String?
    /// Words sent as a new task: the next `task_state` with a new id continues their history.
    private var adopting = false
    private var listenOn = false
    private var hovering = false
    private var lastPrepare = Date.distantPast
    private var lastAnnounced = ""
    private var historyOpen = false

    // MARK: windows and timers
    let panel: BarPanel
    private let effect = BarGlass()
    private let tint = CALayer()
    private let dot = CALayer()
    private let arc = CAShapeLayer()
    private let status = NSTextField(labelWithString: "")
    private let clock = NSTextField(labelWithString: "")
    let field = NSTextField()
    let editor = BarFieldEditor()
    private let historyView = NSScrollView()
    private let historyText = NSTextView()
    private let mic = BarButton(.glyph("mic"), name: "Listen")
    private let modelButton = BarButton(.model("Automatic"), name: "Model for tasks")
    private let chevron = BarButton(.glyph("chevron.down"), name: "History")
    private let minimise = BarButton(.glyph("minus"), name: "Minimise")
    private var buttons: [BarFace.Button: BarButton] = [:]
    private var clockTimer: Timer?
    private var closeWork: DispatchWorkItem?
    private var prepareWork: DispatchWorkItem?
    private var throughWork: DispatchWorkItem?
    private var heardWork: DispatchWorkItem?
    private var armWork: DispatchWorkItem?
    private var listenWork: DispatchWorkItem?
    private var reconnectWork: DispatchWorkItem?
    private var face = BarFace.of(.init())
    private var drag: BarDrag?
    private var wantsLevel = false

    static let width: CGFloat = 520
    static let row: CGFloat = 44
    static let radius: CGFloat = 14

    /// `panel`: the tests bring one that never comes on the screen.
    init(link: BarLink, keys: GlobalKeys, panel: BarPanel = BarController.makePanel(), now: @escaping () -> Date = Date.init,
         defaults: UserDefaults? = nil, reduceMotion: @escaping () -> Bool = { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }) {
        self.link = link
        shortcuts = BarShortcuts(keys: keys, link: link, open: {})
        self.panel = panel
        self.now = now
        self.defaults = defaults
        self.reduceMotion = reduceMotion
        anchor = defaults.map(BarPlace.stored) ?? .center
        super.init()
        build()
        link.onTask = { [weak self] t in self?.taskChanged(t) }
        link.onHeard = { [weak self] h in self?.heardWords(h) }
        link.onTyped = { [weak self] id, how in self?.typedTaken(id, how) }
        effect.onPull = { [weak self] phase, x in self?.pull(phase, x: x) }
        panel.setAccessibilityCustomActions(accessibilityActions())
        shortcuts.open = { [weak self] in self?.toggle() }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.place() }
        }
    }

    static func makePanel() -> BarPanel {
        let p = BarPanel(contentRect: NSRect(x: 0, y: 0, width: width, height: row), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        configure(p)
        return p
    }

    /// The window of the bar. `.nonactivatingPanel` is in the style from the start: it can not be added later.
    static func configure(_ p: BarPanel) {
        p.level = .statusBar
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        p.hasShadow = false
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hidesOnDeactivate = false
        p.isReleasedWhenClosed = false
        p.becomesKeyOnlyIfNeeded = true
        p.sharingType = panelSharing()  // never in a screenshot, as the mark and the cards
        p.appearance = NSAppearance(named: .darkAqua)
        p.alphaValue = 0
    }

    // MARK: shortcut keys

    func applyKey(_ slot: BarKey, _ text: String?) -> BarShortcuts.KeyResult { shortcuts.apply(slot, text) }

    var openKey: Shortcut? { shortcuts.openKey }

    /// The shortcut: open with the keyboard, take the keyboard, or close and give it back.
    func toggle() {
        if mode == .open && hasKeyboard { close() } else if mode == .open { takeKeyboard() } else { open(keyboard: true) }
    }

    /// What "Try it" of the Status tab made of the bar.
    enum Prefill: Equatable {
        /// The words are in the field, not sent.
        case put
        /// The field holds the user's own words: they stay.
        case keptDraft
        /// A task or an approval is on: the bar shows it and nothing is written.
        case busy
    }

    /// Opens the bar with `text` in the field and sends nothing. A draft, a running task and an approval are never written over.
    @discardableResult
    func prefill(_ text: String) -> Prefill {
        if running || approvalUp() {
            open(keyboard: false)
            return .busy
        }
        open(keyboard: true)
        guard field.stringValue.isEmpty, editor.string.isEmpty else { return .keptDraft }
        field.stringValue = text
        editor.string = text
        editor.setSelectedRange(NSRange(location: text.utf16.count, length: 0))
        refresh()
        return .put
    }

    /// Transfer reviewed text without replacing the user's draft or using the clipboard.
    func prefillReviewedDictation(_ draft: ReviewDictationDraft) -> Bool {
        guard !running, !approvalUp(), !reconnecting,
              field.stringValue.isEmpty, editor.string.isEmpty, editor.reviewDraft == nil else { return false }
        open(keyboard: true)
        guard panel.firstResponder === editor,
              field.stringValue.isEmpty, editor.string.isEmpty else { return false }
        editor.reviewDraft = draft
        field.stringValue = draft.suffix
        editor.string = draft.suffix
        editor.markReviewSuffix()
        editor.setSelectedRange(NSRange(location: 0, length: 0))
        refresh()
        return true
    }

    /// An approval card is up.
    var approvalUp: () -> Bool = { ChoiceCard.takesEsc }

    /// The pick of the model changed somewhere else (the menu bar): the button says it.
    func pickerChanged() { refresh() }

    // MARK: window

    private func build() {
        effect.material = .hudWindow
        effect.appearance = NSAppearance(named: .darkAqua)
        effect.state = .active
        effect.blendingMode = .behindWindow
        effect.wantsLayer = true
        effect.layer?.cornerRadius = BarController.radius
        effect.layer?.masksToBounds = true
        effect.layer?.borderWidth = 1
        effect.layer?.borderColor = NSColor.white.withAlphaComponent(0.10).cgColor
        panel.contentView = effect
        // AppKit repaints the material's backing layer. Keep the tint above it and below the controls.
        tint.backgroundColor = glass.withAlphaComponent(0.55).cgColor
        effect.layer?.addSublayer(tint)
        effect.addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
        panel.delegate = self
        panel.setAccessibilityLabel("Robin")
        panel.onKeyEquivalent = { [weak self] e in self?.keyEquivalent(e) ?? false }

        dot.bounds = CGRect(x: 0, y: 0, width: 8, height: 8)
        dot.cornerRadius = 4
        effect.layer?.addSublayer(dot)
        arc.bounds = CGRect(x: 0, y: 0, width: 18, height: 18)
        let p = CGMutablePath()
        p.addArc(center: CGPoint(x: 9, y: 9), radius: 7, startAngle: 0, endAngle: .pi * 1.5, clockwise: false)
        arc.path = p
        arc.fillColor = nil
        arc.strokeColor = rgb(0x6FE3A0).cgColor
        arc.lineWidth = 1.5
        arc.lineCap = .round
        arc.isHidden = true
        effect.layer?.addSublayer(arc)

        status.font = barFont(14)
        status.textColor = NSColor.white.withAlphaComponent(0.92)
        status.lineBreakMode = .byTruncatingTail
        status.setAccessibilityLabel("Status")
        clock.font = NSFont.monospacedDigitSystemFont(ofSize: 13, weight: .regular)
        clock.textColor = barQuiet
        clock.alignment = .right
        clock.lineBreakMode = .byClipping
        // VoiceOver reads the status once per change: the seconds are not a change (`announce`).
        clock.setAccessibilityLabel("Step and time")

        field.font = barFont(14)
        field.textColor = NSColor.white.withAlphaComponent(0.95)
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.lineBreakMode = .byClipping
        field.cell?.isScrollable = true
        field.cell?.usesSingleLineMode = true
        field.delegate = self
        field.setAccessibilityLabel("Tell Robin what to do")
        editor.isFieldEditor = true
        editor.isRichText = true
        editor.importsGraphics = false
        editor.allowsUndo = true
        editor.insertionPointColor = .white
        editor.font = barFont(14)
        editor.textColor = NSColor.white.withAlphaComponent(0.95)
        editor.drawsBackground = false

        historyText.isEditable = false
        historyText.isSelectable = true
        historyText.drawsBackground = false
        historyText.textContainerInset = NSSize(width: 6, height: 6)
        historyText.setAccessibilityLabel("History of this task")
        historyView.documentView = historyText
        historyView.drawsBackground = false
        historyView.hasVerticalScroller = true
        historyView.autohidesScrollers = true
        historyView.isHidden = true

        for v in [status, clock, field, historyView, mic, modelButton, chevron, minimise] as [NSView] { effect.addSubview(v) }
        for b in BarFace.Button.allCases {
            let btn = BarButton(.pill(b.title, primary: b == .goOn || b == .again), name: b.title)
            btn.onClick = { [weak self] in self?.press(b) }
            btn.isHidden = true
            effect.addSubview(btn)
            buttons[b] = btn
        }
        mic.onClick = { [weak self] in self?.toggleListening() }
        modelButton.onClick = { [weak self] in self?.showModelMenu() }
        chevron.onClick = { [weak self] in self?.toggleHistory() }
        minimise.onClick = { [weak self] in self?.minimiseBar() }
        mic.isHidden = true
        modelButton.isHidden = true
        chevron.isHidden = true
    }

    // MARK: show and hide

    func open(keyboard: Bool) {
        let was = mode
        if was == .closed { beforeOpen() }
        mode = .open
        endGoneIfOld()
        refresh()
        place()
        if was != .open {
            onCover(true)
            onTail(nil)
            panel.alphaValue = reduceMotion() ? 1 : 0
            panel.orderFrontRegardless()
            if !reduceMotion() { NSAnimationContext.runAnimationGroup { $0.duration = 0.12; panel.animator().alphaValue = 1 } }
            onFrame()
        }
        if keyboard { takeKeyboard() }
        cancelClose()
        scheduleClose()
        updateClock()
    }

    /// Back to the mark. What was typed stays until the next time.
    func close() {
        guard mode != .closed else { return }
        if task.map({ $0.phase.ended }) == true { endGone = true }
        hide(to: .closed)
    }

    /// E11: the task goes on, the mark says step and time, and the end of it does not bring the bar back.
    func minimiseBar() { if mode == .open { hide(to: .minimised) } }

    private func hide(to m: Mode) {
        mode = m
        drag = nil
        giveBack()
        cancelClose()
        panel.orderOut(nil)
        panel.alphaValue = 0
        historyOpen = false
        onCover(false)
        onFrame()
        refresh()
        updateClock()
    }

    func takeKeyboard() {
        guard mode == .open else { return }
        panel.makeKey()
        panel.makeFirstResponder(field)
        editor.markReviewSuffix()
    }

    /// The keyboard goes back to the user's app at once: Robin may type into it next.
    private func giveBack() {
        guard panel.isKeyWindow else { return }
        panel.makeFirstResponder(nil)
        panel.orderOut(nil)
        if mode == .open { panel.orderFrontRegardless() }
    }

    /// Robin's own click or scroll lands in a window of Robin's otherwise: the bar lets it through from now until 0.6 s after
    /// the last one (Hands.swift refuses a click that would land on a window).
    func letClicksThrough() {
        guard mode == .open else { return }
        panel.ignoresMouseEvents = true
        throughWork?.cancel()
        let w = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.panel.ignoresMouseEvents = false } }
        throughWork = w
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6, execute: w)
    }

    var letsClicksThrough: Bool { panel.ignoresMouseEvents }

    /// The height cards leave under the mark's place: the bar's, or the mark's 30.
    var coverHeight: CGFloat { mode == .open ? panel.frame.height : 30 }

    /// robind is away for over 3 s: the bar says so and keeps what was typed.
    func setReconnecting(_ on: Bool) {
        guard on != reconnecting else { return }
        reconnecting = on
        refresh()
    }

    /// robind went away. After 3 s the bar says "Reconnecting…".
    func robindAway() {
        reconnectWork?.cancel()
        let w = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.setReconnecting(true) } }
        reconnectWork = w
        DispatchQueue.main.asyncAfter(deadline: .now() + 3, execute: w)
    }

    /// A new robind, which knows nothing of the keyboard or the task.
    func daemonConnected() {
        reconnectWork?.cancel()
        if hasKeyboard { link.focus(true) }
        setReconnecting(false)
    }

    /// The actions that put the pointer on the screen: the ones the bar must not cover.
    static func reachesScreen(_ kind: String?) -> Bool { ["click", "scroll", "move", "drag"].contains(kind ?? "") }

    // MARK: robind

    private func taskChanged(_ t: TaskState?) {
        guard let t else {
            task = nil
            taskId = nil
            history.clear()
            endGone = false
            refresh()
            onRunning(false)
            return
        }
        let new = t.id != taskId
        if new {
            if !adopting { history.clear() }
            adopting = false
            taskId = t.id
            endGone = false
        }
        task = t
        taskAt = now()
        heard = nil
        if !t.label.isEmpty && !t.phase.ended { history.robin(t.label) }
        if let say = t.say { history.robin(say) }
        if t.phase.ended { cancelClose(); scheduleClose() } else { cancelClose() }
        refresh()
        updateClock()
        onRunning(!t.phase.ended && t.phase != .paused && t.phase != .pausedShort)
    }

    private func heardWords(_ h: HeardWords) {
        heardWork?.cancel()
        heard = (h.text, h.stage)
        if h.stage != .live {
            let w = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.heard = nil; self?.refresh() } }
            heardWork = w
            DispatchQueue.main.asyncAfter(deadline: .now() + 3, execute: w)
        }
        refresh()
    }

    private func typedTaken(_ id: String, _ how: TypedAs) {
        history.taken(id: id, as: how)
        if how == .task { adopting = true }
        refresh()
    }

    var running: Bool { task.map { !$0.phase.ended } ?? false }

    /// A task of the daemon's, for the face: the end of one is shown until it goes.
    private var shownTask: TaskState? { endGone ? nil : task }

    private func endGoneIfOld() {
        // A task that ended while the bar was closed was shown by the card. The bar opens on a clean line.
        if mode != .open, task?.phase.ended == true { endGone = true }
    }

    // MARK: buttons and keys

    func press(_ b: BarFace.Button) {
        switch b {
        case .stop: link.press(.stop)
        case .goOn: link.press(.goOn)
        case .again:
            cancelClose()
            endGone = true
            refresh()
            link.press(.again)
        case .settings: openSettings()
        }
    }

    /// "Stop task" of the menu.
    func stopTask() { link.press(.stop) }

    private func toggleListening() {
        listenOn.toggle()
        link.listen(listenOn)
        listenWork?.cancel()
        if listenOn {
            // robind ends it after 10 s.
            let w = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.listenOn = false; self?.mic.on = false } }
            listenWork = w
            DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: w)
        }
        mic.on = listenOn
    }

    /// Command-comma and Command-D.
    private func keyEquivalent(_ e: NSEvent) -> Bool {
        guard e.modifierFlags.intersection(.deviceIndependentFlagsMask).subtracting(.capsLock) == .command, !e.isARepeat else { return false }
        switch e.keyCode {
        case UInt16(kVK_ANSI_Comma): openSettings(); return true
        case UInt16(kVK_ANSI_D): toggleListening(); return true
        default: return false
        }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool {
        switch sel {
        case #selector(NSResponder.insertNewline(_:)):
            // The field editor says this only for a Return that is not part of an input method's text.
            if textView.hasMarkedText() { return false }
            sendTyped()
            return true
        case #selector(NSResponder.cancelOperation(_:)):
            escape()
            return true
        case #selector(NSResponder.moveUp(_:)):
            guard BarKeys.upOpensHistory(text: field.stringValue, rows: history.count) else { return false }
            historyOpen = true
            refresh()
            return true
        default: return false
        }
    }

    func windowWillReturnFieldEditor(_ sender: NSWindow, to client: Any?) -> Any? { client as AnyObject === field ? editor : nil }

    func controlTextDidChange(_ n: Notification) {
        refresh()
        // The user stopped typing for 300 ms: robind looks at the screen again for the task (at most once a second).
        prepareWork?.cancel()
        guard hasKeyboard, !field.stringValue.isEmpty else { return }
        let w = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.now().timeIntervalSince(self.lastPrepare) >= 1 else { return }
                self.lastPrepare = self.now()
                self.link.prepare()
            }
        }
        prepareWork = w
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: w)
    }

    private func escape() {
        let a = BarKeys.esc(card: ChoiceCard.takesEsc, running: running, armedFor: escArmedAt.map { now().timeIntervalSince($0) }, textEmpty: field.stringValue.isEmpty)
        switch a {
        case .card: break
        case .arm:
            // robind counts the key itself (UserInputMonitor): the bar says what a second press does.
            escArmedAt = now()
            armWork?.cancel()
            let w = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.escArmedAt = nil; self?.refresh() } }
            armWork = w
            DispatchQueue.main.asyncAfter(deadline: .now() + 1, execute: w)
            refresh()
        case .stop:
            escArmedAt = nil
            armWork?.cancel()
            refresh()
        case .clear:
            editor.reviewDraft = nil
            field.stringValue = ""
            editor.string = ""
            refresh()
        case .close: close()
        }
    }

    /// Return: the words go to robind, and the keyboard goes back to the user's app before the task starts.
    func sendTyped() {
        let raw = field.stringValue
        guard BarKeys.returnKey(text: raw, reconnecting: reconnecting) == .send else { return }
        let words: (text: String, pasted: [Range<Int>])
        if let draft = editor.reviewDraft {
            guard !approvalUp(), let prepared = draft.submission(in: raw, pasted: editor.pastedRanges) else { return }
            words = prepared
        } else {
            words = BarText.prepare(raw, pasted: editor.pastedRanges)
        }
        let (text, pasted) = words
        editor.reviewDraft = nil
        field.stringValue = ""
        editor.string = ""
        giveBack()
        // A new instruction: the end of the last task has no place on the bar any more.
        if task?.phase.ended == true { endGone = true }
        let id = link.type(text, pasted: pasted)
        history.typed(id: id, text)
        log("bar typed chars=\(text.count) pasted=\(pasted.count)")
        refresh()
    }

    func windowDidBecomeKey(_ n: Notification) {
        hasKeyboard = true
        link.focus(true)
        cancelClose()
        refresh()
    }

    func windowDidResignKey(_ n: Notification) {
        guard hasKeyboard else { return }
        hasKeyboard = false
        prepareWork?.cancel()
        link.focus(false)
        refresh()
        scheduleClose()
    }

    // MARK: closing after the end of a task

    private func cancelClose() { closeWork?.cancel(); closeWork = nil }

    /// "Done" stays max(8 s, words / 3.5), at most 30 s. It does not count while the pointer is over the bar, it has the
    /// keyboard, or it holds text. A minimised bar stays minimised.
    private func scheduleClose() {
        guard mode == .open, let t = task, t.phase.ended, !endGone, closeWork == nil else { return }
        let words = (t.say ?? "").split(whereSeparator: \.isWhitespace).count
        arm(after: BarClock.stay(words: words))
    }

    private func arm(after s: Double) {
        let w = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.closeWork = nil
                guard self.mode == .open, self.task?.phase.ended == true else { return }
                if self.hovering || self.hasKeyboard || self.dragging || !self.field.stringValue.isEmpty { return self.arm(after: 2) }
                self.close()
            }
        }
        closeWork = w
        DispatchQueue.main.asyncAfter(deadline: .now() + s, execute: w)
    }

    // MARK: model menu

    private func showModelMenu() {
        let rows = picker.rows(), picked = picker.picked()
        let menu = NSMenu()
        ModelMenu.fill(menu, rows: rows, picked: picked, target: self, action: #selector(modelPicked(_:)))
        menu.addItem(.separator())
        let settings = NSMenuItem(title: "Settings\u{2026}", action: #selector(menuSettings), keyEquivalent: "")
        settings.target = self
        menu.addItem(settings)
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: modelButton.bounds.height + 4), in: modelButton)
    }

    @objc private func modelPicked(_ i: NSMenuItem) {
        let v = i.representedObject as? String
        picker.pick(v?.isEmpty == false ? v : nil)
        refresh()
    }

    @objc private func menuSettings() { openSettings() }

    private func toggleHistory() {
        historyOpen.toggle()
        refresh()
    }

    // MARK: clock

    /// One timer, only while a task works and the bar or the minimised mark shows the seconds (the closed bar costs none).
    private func updateClock() {
        let need = mode != .closed && task?.phase == .working && !endGone
        if need && clockTimer == nil {
            clockTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] timer in
                guard let self else { timer.invalidate(); return }
                MainActor.assumeIsolated { self.tick() }
            }
        } else if !need, let t = clockTimer {
            t.invalidate()
            clockTimer = nil
        }
        tick()
    }

    var hasClockTimer: Bool { clockTimer != nil }

    private func tick() {
        guard let t = task, mode != .closed, !endGone || mode == .minimised else {
            onTail(nil)
            return
        }
        let s = BarClock.seconds(ms: t.ms, since: now().timeIntervalSince(taskAt), working: t.phase == .working)
        let text = BarClock.text(step: t.step, seconds: s)
        clock.stringValue = text
        clock.toolTip = t.phase.ended ? BarClock.first(ms: t.firstMs) : nil
        onTail(mode == .minimised && !t.phase.ended ? text : nil)
    }

    // MARK: drawing

    var currentFace: BarFace { face }

    private func refresh() {
        let c = BarFace.Context(task: shownTask, typing: hasKeyboard && !field.stringValue.isEmpty, escArmed: escArmedAt != nil,
                                reconnecting: reconnecting, heard: heard?.text)
        face = BarFace.of(c)
        syncLevel()
        guard mode != .closed || panel.isVisible else { return }
        layout()
        announce()
        tick()
    }

    private func announce() {
        guard mode == .open, face.status != lastAnnounced else { return }
        lastAnnounced = face.status
        guard !face.status.isEmpty else { return }
        NSAccessibility.post(element: status, notification: .announcementRequested,
                             userInfo: [.announcement: face.status, .priority: NSAccessibilityPriorityLevel.medium.rawValue])
    }

    private func layout() {
        let f = face
        field.placeholderAttributedString = NSAttributedString(string: f.placeholder, attributes: [.font: barFont(14), .foregroundColor: barQuiet])
        status.stringValue = f.status
        status.textColor = f.failed ? rgb(0xFF8A8A) : NSColor.white.withAlphaComponent(heard?.stage == .live || task != nil || heard == nil ? 0.92 : 0.6)
        status.isHidden = f.status.isEmpty
        clock.isHidden = !f.clock || f.status.isEmpty
        for (b, v) in buttons { v.isHidden = !f.buttons.contains(b) }
        let rows = shownHistory
        let showChevron = history.chevron
        chevron.isHidden = !showChevron
        chevron.set(.glyph(historyOpen ? "chevron.up" : "chevron.down"))
        chevron.name = historyOpen ? "Hide history" : "Show history"
        modelButton.isHidden = !f.model
        mic.isHidden = !f.model
        let pickedTitle = BarPick.title(of: picker.picked(), in: picker.rows())
        modelButton.set(.model(pickedTitle))
        modelButton.setAccessibilityValue(pickedTitle)

        // The glass: one row, or two when a task is on or has ended; history under them.
        let H = BarController.row * (f.twoRows ? 2 : 1)
        let histH: CGFloat = historyOpen && !rows.isEmpty ? histHeight(rows) : 0
        let total = H + histH
        historyView.isHidden = histH == 0
        let W = BarController.width
        func y(row: Int, h: CGFloat) -> CGFloat { total - BarController.row * CGFloat(row + 1) + (BarController.row - h) / 2 }
        // The right edge, from the right: minimise, history, then whatever the row has.
        var x = W - 8
        minimise.frame = NSRect(x: x - 28, y: y(row: 0, h: 28), width: 28, height: 28)
        x -= 28
        if showChevron { chevron.frame = NSRect(x: x - 28, y: y(row: 0, h: 28), width: 28, height: 28); x -= 28 }
        x -= 6
        let top = 0
        if f.twoRows {
            for b in f.buttons.reversed() {
                let w = BarButton.width(.pill(b.title, primary: false))
                buttons[b]?.frame = NSRect(x: x - w, y: y(row: top, h: 28), width: w, height: 28)
                x -= w + 8
            }
            clock.frame = NSRect(x: x - 120, y: y(row: top, h: 18), width: 120, height: 18)
            let statusRight = clock.isHidden ? x : x - 126
            status.frame = NSRect(x: 34, y: y(row: top, h: 20), width: max(40, statusRight - 34), height: 20)
            // Second row: the field, and the model with the microphone.
            var r = W - 16
            if f.model {
                let w = BarButton.width(modelButton.kind)
                modelButton.frame = NSRect(x: r - w, y: y(row: 1, h: 28), width: w, height: 28)
                r -= w + 6
                mic.frame = NSRect(x: r - 28, y: y(row: 1, h: 28), width: 28, height: 28)
                r -= 34
            }
            field.frame = NSRect(x: 34, y: y(row: 1, h: 22), width: max(40, r - 34 - 6), height: 22)
        } else {
            for v in buttons.values { v.frame = .zero }
            var r = x
            if f.model {
                let w = BarButton.width(modelButton.kind)
                modelButton.frame = NSRect(x: r - w, y: y(row: 0, h: 28), width: w, height: 28)
                r -= w + 6
                mic.frame = NSRect(x: r - 28, y: y(row: 0, h: 28), width: 28, height: 28)
                r -= 34
            }
            field.frame = NSRect(x: 34, y: y(row: 0, h: 22), width: max(40, r - 34 - 6), height: 22)
        }
        // A reconnecting bar has no row for the field to share: it stays, and Return waits.
        historyView.frame = NSRect(x: 8, y: 6, width: W - 16, height: max(0, histH - 10))
        fillHistory(rows)

        // The dot and the arc, in the colours of the mark.
        let colors: [BarFace.Dot: UInt32] = [.idle: 0x8A8D91, .listening: 0xD7263D, .working: 0x1F7A4D, .paused: 0xE9B949, .waiting: 0xE9B949, .done: 0x2FB36A, .error: 0xD7263D]
        let centre = CGPoint(x: 20, y: total - BarController.row / 2)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        tint.frame = CGRect(x: 0, y: 0, width: W, height: total)
        dot.position = centre
        dot.backgroundColor = rgb(colors[f.dot] ?? 0x8A8D91).cgColor
        arc.position = centre
        arc.isHidden = !f.spinning
        CATransaction.commit()
        arc.removeAnimation(forKey: "spin")
        dot.removeAnimation(forKey: "pulse")
        if f.spinning && !reduceMotion() && mode == .open {
            let a = CABasicAnimation(keyPath: "transform.rotation.z")
            a.fromValue = 0; a.toValue = -2 * Double.pi; a.duration = 0.9; a.repeatCount = .infinity
            arc.add(a, forKey: "spin")
        }
        if f.dot == .listening && !reduceMotion() && mode == .open {
            let a = CABasicAnimation(keyPath: "opacity")
            a.fromValue = 0.5; a.toValue = 1.0; a.duration = 0.6; a.autoreverses = true; a.repeatCount = .infinity
            dot.add(a, forKey: "pulse")
        }
        chain(f)
        let old = panel.frame
        let h = total
        if abs(old.height - h) > 0.5 || old.width != W {
            place()
            onFrame()
        }
    }

    /// Tab: the field, the model, the buttons, history, minimise.
    private func chain(_ f: BarFace) {
        var order: [NSView] = [field]
        if f.model { order += [modelButton, mic] }
        order += f.buttons.compactMap { buttons[$0] }
        if history.chevron { order.append(chevron) }
        order.append(minimise)
        for (i, v) in order.enumerated() { v.nextKeyView = order[(i + 1) % order.count] }
        panel.initialFirstResponder = field
    }

    // MARK: history

    private var shownHistory: [BarHistory.Row] { history.rows }

    private func histHeight(_ rows: [BarHistory.Row]) -> CGFloat { min(300, CGFloat(rows.count) * 22 + 22) }

    private func fillHistory(_ rows: [BarHistory.Row]) {
        guard !historyView.isHidden else { return }
        let s = NSMutableAttributedString()
        for r in rows {
            s.append(NSAttributedString(string: r.who_ + "  ", attributes: [.font: barFont(12, .semibold), .foregroundColor: barQuiet]))
            s.append(NSAttributedString(string: r.text + "\n", attributes: [.font: barFont(13), .foregroundColor: NSColor.white.withAlphaComponent(0.92)]))
        }
        if historyText.textStorage?.string != s.string { historyText.textStorage?.setAttributedString(s) }
        historyText.frame = NSRect(x: 0, y: 0, width: historyView.contentSize.width, height: max(historyView.contentSize.height, 22 * CGFloat(rows.count) + 12))
        historyText.scrollToEndOfDocument(nil)
    }

    var historyIsOpen: Bool { historyOpen && !history.rows.isEmpty }

    // MARK: place

    /// Where the mark sits: the top edge is the mark's, the left edge is the anchor's. While the bar is pulled it keeps its place.
    func place() {
        guard let g = geometry?() ?? (screen() ?? NSScreen.main).map(BarScreen.init) else { return }
        let h = BarController.row * (face.twoRows ? 2 : 1) + (historyIsOpen ? histHeight(shownHistory) : 0)
        let x = dragging ? BarPlace.clamp(x: panel.frame.minX, width: BarController.width, on: g) : BarPlace.x(anchor, width: BarController.width, on: g)
        let f = NSRect(x: x, y: g.top - h, width: BarController.width, height: h)
        if mode == .open { panel.setFrame(f, display: true) } else { panel.setFrame(f, display: false) }
    }

    // MARK: pull

    /// The glass is being pulled, not only pressed.
    var dragging: Bool { drag?.moved == true }

    /// A press, a move or a let-go of the pointer on the glass, `x` in screen coordinates. Only the glass sends it: the field, the
    /// buttons and the history take their own presses. It never takes the keyboard, and the app under the bar hears nothing.
    func pull(_ phase: BarGlass.Phase, x: CGFloat) {
        guard mode == .open, let g = geometry?() ?? (screen() ?? NSScreen.main).map(BarScreen.init) else { drag = nil; return }
        switch phase {
        case .down:
            drag = BarDrag(mouseX: x, left: panel.frame.minX)
        case .moved:
            guard var d = drag else { return }
            let left = d.move(to: x, width: panel.frame.width, on: g)
            drag = d
            if let left { panel.setFrameOrigin(NSPoint(x: left, y: panel.frame.minY)) }
        case .up:
            guard let d = drag else { return }
            drag = nil
            if d.moved { setAnchor(BarPlace.nearest(midX: panel.frame.midX, width: panel.frame.width, on: g)) }
        }
    }

    /// The bar goes to an anchor, and stays there the next time: the mark and the cards follow it.
    func setAnchor(_ a: BarAnchor) {
        if a != anchor, let defaults { BarPlace.store(a, in: defaults) }
        anchor = a
        panel.setAccessibilityCustomActions(accessibilityActions())
        place()
        onFrame()
    }

    /// VoiceOver's way to the other two places, for whoever can not pull.
    private func accessibilityActions() -> [NSAccessibilityCustomAction] {
        BarAnchor.allCases.filter { $0 != anchor }.map { a in
            NSAccessibilityCustomAction(name: a.action) { [weak self] in MainActor.assumeIsolated { self?.setAnchor(a) }; return true }
        }
    }

    // MARK: sound level

    /// The listening dot is on screen: the bar is open and shows what Robin hears.
    private func syncLevel() {
        let want = mode == .open && face.dot == .listening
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

    @objc func mouseEntered(with event: NSEvent) { hovering = true }
    @objc func mouseExited(with event: NSEvent) { hovering = false }
}

extension TaskState.Phase {
    /// The task is over.
    var ended: Bool { self == .done || self == .stopped || self == .failed }
}
