import AppKit
import ApplicationServices
import AVFoundation
import ServiceManagement

@main
struct RobinMain {
    @MainActor static func main() {
        LogFile.redirectStderr()
        let app = NSApplication.shared
        let delegate = AppController()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.run()
    }
}

@MainActor
final class AppController: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let flags = Flags.parse()
    private let daemon = Daemon()
    private var presence: PresenceMark!
    private var actions: Actions!
    private var front: FrontApp!
    private var ears: Ears!
    private var statusItem: NSStatusItem!
    private let statusLine = NSMenuItem(title: "Starting", action: nil, keyEquivalent: "")
    private let pauseItem = NSMenuItem(title: "Pause listening", action: #selector(togglePause), keyEquivalent: "")
    private var paused = false
    /// P5 ambient help: off by default, remembered across launches.
    private let ambientItem = NSMenuItem(title: "Ambient help", action: #selector(toggleAmbient), keyEquivalent: "")
    private static let ambientKey = "ambientHelp"
    private var ambientOn: Bool { UserDefaults.standard.bool(forKey: AppController.ambientKey) }
    /// Off until the user turns it on. macOS remembers it, and System Settings can turn it off too.
    private let loginItem = NSMenuItem(title: "Open at login", action: #selector(toggleLogin), keyEquivalent: "")
    private var screenLook: ScreenLook!
    private var ink: InkOverlay!
    private var hands: Hands!
    private var choice: ChoiceCard!
    private var userInput: UserInputMonitor!
    private var notifications: NotificationWatcher!
    private var voice: Voice!
    private let screenItem = NSMenuItem(title: "Allow Screen Recording (to ask about the screen)\u{2026}", action: #selector(openScreenSettings), keyEquivalent: "")
    private let axItem = NSMenuItem(title: "Allow Accessibility (exact pointing)\u{2026}", action: #selector(askAccessibility), keyEquivalent: "")
    private let micItem = NSMenuItem(title: "Allow Microphone (to hear you)\u{2026}", action: #selector(openMicSettings), keyEquivalent: "")
    private var axHintShown = false
    /// Why Robin cannot hear, while it cannot.
    private var earsProblem: String?
    /// When robind last asked for an Esc key press: that one is Robin's own.
    private var ownEscAt = 0.0

    func applicationDidFinishLaunching(_ n: Notification) {
        presence = PresenceMark()
        presence.onDrop = { [weak self] m in self?.daemon.send(m) }   // P6 drag-in: `dropped` goes to robind
        actions = Actions(daemon: daemon)
        front = FrontApp(daemon: daemon)
        screenLook = ScreenLook(daemon: daemon, fixedImage: flags.screenImage)
        screenLook.onHint = { [weak self] s in self?.statusLine.title = s }
        ink = InkOverlay()
        hands = Hands(daemon: daemon, actions: actions)
        choice = ChoiceCard(daemon: daemon)
        voice = Voice(daemon: daemon, silent: flags.audioFile != nil)
        choice.screen = { [weak self] in self?.presence.currentScreen }
        userInput = UserInputMonitor(daemon: daemon)
        userInput.start()
        // P5 notification summary: banners go to robind (not in the test modes, where the screen is not real).
        notifications = NotificationWatcher(daemon: daemon)
        if flags.audioFile == nil && flags.screenImage == nil { notifications.start() }
        ink.cardScreen = { [weak self] in self?.presence.currentScreen }
        ink.choice = choice
        choice.onGone = { [weak self] id in self?.ink.choiceGone(id) }
        // The hot key takes Esc from the input monitor, and robind counts Esc presses to stop a task or lesson.
        ink.onEsc = { [weak self] in
            guard let self, nowMs() - self.ownEscAt > 500 else { return }
            self.daemon.send(["type": "user_input", "kind": "esc", "t": nowMs()])
        }
        ink.onTextClosed = { [weak self] id in self?.daemon.send(["type": "card_closed", "id": id]) }
        presence.onScreensChanged = { [weak self] in self?.choice.relayout() }
        ink.onShown = { [weak self] id, snapped in
            self?.daemon.send(["type": "ink_shown", "id": id, "t_shown": nowMs(), "snapped": snapped])
        }
        if let out = ProcessInfo.processInfo.environment["ROBIN_INK_SNAPSHOT"], let bg = flags.screenImage {
            ink.afterDraw = { [weak self] in
                guard let self else { return }
                let p = NSEvent.mouseLocation
                let s = NSScreen.screens.first { NSMouseInRect(p, $0.frame, false) } ?? NSScreen.screens[0]
                InkSnapshot.write(to: out, background: bg, screen: s, ink: self.ink.inkPanels,
                                  glassy: [self.ink.cardPanel, self.presence.panelForSnapshot])
            }
        }
        daemon.onTranscriptSent = { [weak self] t in
            DispatchQueue.main.async { self?.presence.setTranscript(t) }
        }
        buildMenu()

        daemon.onMessage = { [weak self] m in self?.route(m) }
        daemon.onConnect = { [weak self] in
            guard let self else { return }
            self.front.report()
            self.daemon.send(["type": "ambient", "on": self.ambientOn])
            self.voice.stop()  // a new robind knows nothing of what the old one queued
            // Nor of its task, question or drawing.
            let wasBusy = self.presence.isBusy
            let asked = self.choice.dismissAll()
            self.ink.newDaemon()
            if let p = self.earsProblem { self.presence.fromDaemon(state: "error", label: p) }
            else { self.presence.fromDaemon(state: "idle", label: nil) }
            if wasBusy || asked { self.ink.showCard("I restarted. Please ask again.", ttlMs: 8000, error: false) }
        }
        presence.setAmbient(ambientOn)
        daemon.onStuck = { [weak self] text in
            MainActor.assumeIsolated {
                self?.statusLine.title = text
                self?.presence.fromDaemon(state: "error", label: text)
            }
        }
        daemon.start(spawn: !flags.noDaemon)

        // Look needs Screen Recording. Ask once at launch (macOS shows its prompt only the first time), so it is
        // granted before the first question. Never in test mode.
        if flags.audioFile == nil && flags.screenImage == nil { ScreenLook.requestIfNeeded() }

        ears = Ears(daemon: daemon, audioFile: flags.audioFile)
        ears.onStatus = { [weak self] s in DispatchQueue.main.async { self?.statusLine.title = s } }
        ears.onProblem = { [weak self] p in
            DispatchQueue.main.async {
                guard let self else { return }
                let old = self.earsProblem
                self.earsProblem = p
                if let p { self.presence.fromDaemon(state: "error", label: p) } else if let old { self.presence.clearError(old) }
            }
        }
        ears.start()

        if let t = flags.exitAfter {
            DispatchQueue.main.asyncAfter(deadline: .now() + t) { NSApp.terminate(nil) }
        }
    }

    func applicationWillTerminate(_ n: Notification) {
        daemon.shutdown()
    }

    private func route(_ m: [String: Any]) {
        switch m["type"] as? String {
        case "presence":
            let s = m["state"] as? String ?? "idle"
            log("presence \(s)")
            presence.fromDaemon(state: s, label: m["label"] as? String)
        case "action":
            actions.handle(m)
        case "capture_screen":
            guard let id = m["id"] as? String else { return }
            log("capture_screen \(id)")
            // An ambient glance reads text only: no screenshot, and it must not make a question's ink stale.
            if m["ax_only"] as? Bool ?? false { screenLook.capture(id: id, ax: true, axOnly: true); return }
            ink.newRequest()
            screenLook.capture(id: id, ax: m["ax"] as? Bool ?? false, exclude: m["exclude"] as? [String] ?? [])
        case "ink":
            guard let id = m["id"] as? String, let marks = m["marks"] as? [[String: Any]] else { return }
            let ttl = m["ttl_ms"] as? Double ?? 8000
            let box = MessageDict(["marks": marks])
            let count = marks.count
            // A fixed test screenshot is not the real screen: nothing to snap to.
            let snap = flags.screenImage == nil
            let g = ink.requestGen
            DispatchQueue.global(qos: .userInteractive).async { [weak self] in
                let raw = box.value["marks"] as? [[String: Any]] ?? []
                let (snapped, n) = snap ? Snapper.snap(raw) : (raw, 0)
                let out = MessageDict(["marks": snapped])
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        // Cleared (Robin, clear / Esc) or a new question started while snapping: stale.
                        guard g == self.ink.requestGen, !self.choice.isGone(id) else { log("ink \(id) dropped (stale)"); return }
                        log("ink \(id) marks=\(count) snapped=\(n)")
                        self.ink.show(id: id, marks: out.value["marks"] as? [[String: Any]] ?? [], snapped: n, ttlMs: ttl)
                        if !Snapper.allowed && !self.axHintShown {
                            self.axHintShown = true
                            self.statusLine.title = "Tip: allow Accessibility in this menu for exact pointing"
                        }
                    }
                }
            }
        case "card":
            guard let t = m["text"] as? String else { return }
            ink.showCard(t, ttlMs: m["ttl_ms"] as? Double ?? 8000, error: m["error"] as? Bool ?? false, id: m["id"] as? String)
        case "card_text":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            ink.growCard(id: id, t)
        case "act":
            if let a = m["action"] as? [String: Any], let k = a["keys"] as? String, ["esc", "escape"].contains(k.lowercased()) { ownEscAt = nowMs() }
            hands.handle(m)
        case "choice_card":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            ink.clear()  // an older answer card or ink would sit where the buttons are, and Esc must reach the choice
            choice.show(id: id, text: t, yes: m["yes"] as? String ?? "Yes", no: m["no"] as? String ?? "No",
                        ttlMs: m["ttl_ms"] as? Double ?? 60000, keys: m["keys"] as? Bool ?? true,
                        options: m["options"] as? [String] ?? [], input: m["input"] as? Bool ?? false)
        case "speak":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            voice.speak(id: id, text: t)
        case "speak_stop":
            voice.stop()
        case "clear_ink":
            ink.clear()  // a choice card stays: only its own `dismiss_choice` takes it down
        case "dismiss_choice":
            guard let id = m["id"] as? String else { return }
            choice.dismiss(id: id)
        default: break
        }
    }

    // MARK: menu

    private func buildMenu() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        let img = NSImage(systemSymbolName: "bird", accessibilityDescription: "Robin")
            ?? NSImage(systemSymbolName: "circle.fill", accessibilityDescription: "Robin")
        img?.isTemplate = true
        statusItem.button?.image = img
        let menu = NSMenu()
        statusLine.isEnabled = false
        menu.addItem(statusLine)
        menu.addItem(.separator())
        pauseItem.target = self
        menu.addItem(pauseItem)
        ambientItem.target = self
        ambientItem.state = ambientOn ? .on : .off
        menu.addItem(ambientItem)
        loginItem.target = self
        menu.addItem(loginItem)
        micItem.target = self
        menu.addItem(micItem)
        screenItem.target = self
        axItem.target = self
        menu.addItem(screenItem)
        menu.addItem(axItem)
        menu.delegate = self
        let restart = NSMenuItem(title: "Restart Robin", action: #selector(restartApp), keyEquivalent: "")
        restart.target = self
        menu.addItem(restart)
        let audit = NSMenuItem(title: "Open audit log", action: #selector(openAudit), keyEquivalent: "")
        audit.target = self
        menu.addItem(audit)
        menu.addItem(.separator())
        let quit = NSMenuItem(title: "Quit Robin", action: #selector(quitApp), keyEquivalent: "q")
        quit.target = self
        menu.addItem(quit)
        statusItem.menu = menu
    }

    @objc private func togglePause() {
        paused.toggle()
        pauseItem.title = paused ? "Resume listening" : "Pause listening"
        ears.setPaused(paused)
        presence.paused = paused
    }

    /// Ambient help: Robin listens to room talk and reads the front window's text to offer facts unasked.
    @objc private func toggleAmbient() {
        let on = !ambientOn
        UserDefaults.standard.set(on, forKey: AppController.ambientKey)
        ambientItem.state = on ? .on : .off
        presence.setAmbient(on)
        daemon.send(["type": "ambient", "on": on])
    }

    @objc private func toggleLogin() {
        let s = SMAppService.mainApp
        do { if s.status == .enabled { try s.unregister() } else { try s.register() } }
        catch {
            log("open at login failed: \((error as NSError).code)")
            if s.status != .requiresApproval { statusLine.title = "Could not change \u{201C}Open at login\u{201D}" }
        }
        // Turned off in System Settings before: only the user can allow it again, there.
        if s.status == .requiresApproval { SMAppService.openSystemSettingsLoginItems() }
    }

    @objc private func openAudit() {
        let dir = supportDir()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let f = dir.appendingPathComponent("audit.jsonl")
        if FileManager.default.fileExists(atPath: f.path) { NSWorkspace.shared.activateFileViewerSelecting([f]) }
        else { NSWorkspace.shared.open(dir) }
    }

    @objc private func quitApp() { NSApp.terminate(nil) }

    /// Menu item and "Robin, restart": a new Screen Recording permission only takes effect in a new process.
    @objc private func restartApp() { Relaunch.now() }

    /// Permission items show only while the permission is missing.
    func menuWillOpen(_ menu: NSMenu) {
        micItem.isHidden = flags.audioFile != nil || AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
        screenItem.isHidden = flags.screenImage != nil || ScreenLook.screenAllowed
        axItem.isHidden = Snapper.allowed
        loginItem.state = SMAppService.mainApp.status == .enabled ? .on : .off
    }

    @objc private func openMicSettings() {
        if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone") { NSWorkspace.shared.open(u) }
    }

    @objc private func openScreenSettings() {
        if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") { NSWorkspace.shared.open(u) }
    }

    /// Only from this menu item, never on its own.
    @objc private func askAccessibility() {
        let opts = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
        if !AXIsProcessTrustedWithOptions(opts), let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(u)
        }
    }
}
