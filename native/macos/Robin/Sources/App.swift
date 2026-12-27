import AppKit
import ApplicationServices
import ServiceManagement

@main
struct RobinMain {
    @MainActor static func main() {
        Headless.runIfRequested(Array(CommandLine.arguments.dropFirst()))
        if let f = SettingsFixture.parse(CommandLine.arguments) { f.run() }
        // A test run keeps the stderr it was given.
        if !Flags.parse().testRun { LogFile.redirectStderr() }
        let app = NSApplication.shared
        let delegate = AppController()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.run()
    }
}

@MainActor
final class AppController: NSObject, NSApplicationDelegate, NSMenuDelegate, NSMenuItemValidation {
    private let flags = Flags.parse()
    private let daemon = Daemon()
    private var presence: PresenceMark!
    private var actions: Actions!
    private var front: FrontApp!
    private var ears: Ears!
    private var reviewDictation: ReviewDictationPanel?
    private var statusItem: NSStatusItem!
    /// The headline of the settings window.
    private let statusLine = NSMenuItem(title: "Starting…", action: nil, keyEquivalent: "")
    private let pauseItem = NSMenuItem(title: "Pause listening", action: #selector(togglePause), keyEquivalent: "")
    /// P5 ambient help: `ambient_help` of settings.json, off by default.
    private let ambientItem = NSMenuItem(title: "Ambient help", action: #selector(toggleAmbient), keyEquivalent: "")
    /// Off until the user turns it on. macOS remembers it, and System Settings can turn it off too.
    private let loginItem = NSMenuItem(title: "Open at login", action: #selector(toggleLogin), keyEquivalent: "")
    private var screenLook: ScreenLook!
    private var overlay: AnswerOverlay!
    private var ink: Ink { overlay.ink }
    private var bar: BarLink!
    private var barUI: BarController!
    private let openItem = NSMenuItem(title: "Open Robin", action: #selector(openBar), keyEquivalent: "")
    private let stopItem = NSMenuItem(title: "Stop task", action: #selector(stopTask), keyEquivalent: "")
    /// "Model" of the menu: the same list as the bar's model button.
    private let modelItem = NSMenuItem(title: "Model", action: nil, keyEquivalent: "")
    private var taskRunning = false
    /// Who looks at the microphone's level: the Status tab, a listening bar and a listening mark.
    private let levels = LevelFeed()
    private var dot: DotLink!
    private var hands: Hands!
    private var choice: ChoiceCard!
    private var userInput: UserInputMonitor!
    private var notifications: NotificationWatcher!
    private var voice: Voice!
    private var model: SettingsModel!
    private var settings: SettingsWindow!
    /// Why Robin cannot hear, while it cannot.
    private let earsWatch = EarsWatch()
    /// UserDefaults. `pausedKey`: a pause lasts until the user ends it. `shownKey`: the window opened by itself once.
    /// `reopenKey`: a restart from the window opens it again.
    private static let pausedKey = "listeningPaused", shownKey = "settingsShown", reopenKey = "settingsReopen"

    func applicationDidFinishLaunching(_ n: Notification) {
        presence = PresenceMark()
        presence.onDrop = { [weak self] m in self?.daemon.send(m) }   // P6 drag-in: `dropped` goes to robind
        actions = Actions(daemon: daemon)
        front = FrontApp(daemon: daemon)
        screenLook = ScreenLook(daemon: daemon, fixedImage: flags.screenImage)
        overlay = AnswerOverlay()
        bar = BarLink { [weak self] in self?.daemon.send($0) }
        dot = DotLink { [weak self] in self?.daemon.send($0) }
        hands = Hands(daemon: daemon, actions: actions)
        choice = ChoiceCard(daemon: daemon)
        // A test run keeps no preference of the user's.
        barUI = BarController(link: bar, keys: CarbonKeys(), defaults: flags.testRun ? nil : .standard)
        barUI.screen = { [weak self] in self?.presence.currentScreen }
        barUI.beforeOpen = { [weak self] in self?.presence.followPointer() }
        presence.anchor = { [weak self] in self?.barUI.anchor ?? .center }
        levels.measuring = { [weak self] on in
            self?.ears?.onLevel = on ? { v in MainActor.assumeIsolated { self?.levels.send(v) } } : nil
        }
        barUI.onWantsLevel = { [weak self] on in
            if on {
                self?.levels.use("bar") { v in self?.barUI.level(v) }
            } else {
                self?.levels.use("bar", nil)
            }
        }
        presence.onWantsLevel = { [weak self] on in
            if on {
                self?.levels.use("mark") { v in self?.presence.level(v) }
            } else {
                self?.levels.use("mark", nil)
            }
        }
        barUI.onCover = { [weak self] on in self?.presence.covered = on }
        barUI.onTail = { [weak self] t in self?.presence.tail = t }
        barUI.onFrame = { [weak self] in self?.overlay.relayout(); self?.choice.relayout() }
        barUI.openSettings = { [weak self] in self?.settings.open(.tasks) }
        barUI.onRunning = { [weak self] on in self?.taskRunning = on; self?.updateStatusIcon() }
        barUI.picker = BarPicker(rows: { [weak self] in self?.model.taskModels ?? [] }, picked: { [weak self] in self?.model.taskModel },
                                 pick: { [weak self] in self?.model.pickTaskModel($0) })
        choice.markHeight = { [weak self] in self?.barUI.coverHeight ?? 30 }
        choice.anchor = { [weak self] in self?.barUI.anchor ?? .center }
        voice = Voice(daemon: daemon, silent: flags.audioFile != nil)
        choice.screen = { [weak self] in self?.presence.currentScreen }
        userInput = UserInputMonitor(daemon: daemon)
        userInput.start()
        // P5 notification summary: banners go to robind (not in the test modes, where the screen is not real).
        // It runs while `notification_summaries` is on (applySettings).
        notifications = NotificationWatcher(daemon: daemon)
        overlay.cardScreen = { [weak self] in self?.presence.currentScreen }
        overlay.markHeight = { [weak self] in self?.barUI.coverHeight ?? 30 }
        overlay.anchor = { [weak self] in self?.barUI.anchor ?? .center }
        overlay.choice = choice
        choice.onGone = { [weak self] id in
            self?.daemon.cancelHeldSpeech()
            self?.overlay.choiceGone(id)
        }
        // The hot key takes Esc from the input monitor, and robind counts Esc presses to stop a task or lesson.
        overlay.onEsc = { [weak self] in UserTouch.happened(); self?.daemon.send(["type": "user_input", "kind": "esc", "t": nowMs()]) }
        overlay.onAnswerClosed = { [weak self] id in
            self?.voice.close(answer: id)
            self?.daemon.send(["type": "card_closed", "id": id])
        }
        presence.onScreensChanged = { [weak self] in self?.choice.relayout() }
        ink.onShown = { [weak self] id, snapped in
            self?.daemon.send(["type": "ink_shown", "id": id, "t_shown": nowMs(), "snapped": snapped])
        }
        if let out = ProcessInfo.processInfo.environment["ROBIN_INK_SNAPSHOT"], let bg = flags.screenImage {
            overlay.afterDraw = { [weak self] in
                guard let self else { return }
                let p = NSEvent.mouseLocation
                let s = NSScreen.screens.first { NSMouseInRect(p, $0.frame, false) } ?? NSScreen.screens[0]
                InkSnapshot.write(to: out, background: bg, screen: s, ink: self.ink.allPanels,
                                  glassy: [self.overlay.cardPanel, self.presence.panelForSnapshot])
            }
        }
        daemon.onTranscriptSent = { [weak self] t in
            DispatchQueue.main.async { self?.presence.setTranscript(t) }
        }
        buildSettings()
        buildMenu()
        // Before robind has said what the file holds: the shortcut that applies until then.
        applySettingsKeys()

        daemon.onMessage = { [weak self] m in self?.route(m) }
        daemon.onConnect = { [weak self] in
            guard let self else { return }
            self.front.report()
            self.model.connected()
            self.model.language.connected()
            self.ears?.daemonConnectionChanged()
            self.voice.newDaemon()
            // Nor does it know of the old one's task, question or drawing.
            let wasBusy = self.presence.isBusy
            let asked = self.choice.dismissAll()
            let lost = self.daemon.takeLostCommand()
            self.overlay.newDaemon()
            self.bar.newDaemon()
            self.barUI.daemonConnected()
            if let p = self.earsWatch.problem { self.presence.fromDaemon(state: "error", label: p) }
            else { self.presence.fromDaemon(state: "idle", label: nil) }
            if wasBusy || asked || lost { self.overlay.showCard("I restarted. Please ask again.", ttlMs: 8000, error: false) }
        }
        daemon.onDisconnect = { [weak self] in
            MainActor.assumeIsolated {
                self?.ears?.daemonConnectionChanged()
                self?.reviewDictation?.session.connectionLost()
                self?.barUI.robindAway()
                self?.model.disconnected()
                self?.hands.daemonGone()
                self?.screenLook.daemonGone()
            }
        }
        daemon.onNotHeard = { [weak self] in
            MainActor.assumeIsolated { self?.overlay.showCard("I didn\u{2019}t get that. Please ask again.", ttlMs: 8000, error: false) }
        }
        daemon.onStuck = { [weak self] text in
            MainActor.assumeIsolated {
                self?.model.helperStopped()
                self?.presence.fromDaemon(state: "error", label: text)
            }
        }
        // Before robind reads it.
        if !flags.testRun {
            SettingsFile.firstRun(at: RobinFiles.standard().settings, support: supportDir(), defaults: .standard)
        }
        daemon.start(spawn: !flags.noDaemon)

        earsWatch.changed = { [weak self] in self?.model.ears($0) }
        ears = Ears(daemon: daemon, audioFile: flags.audioFile, waitForVoiceSettings: !flags.testRun,
                    refinementBackend: flags.testRun ? nil : .installedApple)
        ears.onRefinementStatus = { [weak self] status in
            MainActor.assumeIsolated { self?.model.voiceRefinementStatus = status }
        }
        bar.onTalkKey = { [weak ears = self.ears] event in ears?.talkKey(event) }
        ears.onStatus = { [weak self] s in
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.earsWatch.status(s) }
            }
        }
        ears.onProblem = { [weak self] p in
            DispatchQueue.main.async {
                guard let self else { return }
                let old = self.earsWatch.problem
                self.earsWatch.hasProblem(p)
                if let p { self.presence.fromDaemon(state: "error", label: p) } else if let old { self.presence.clearError(old) }
            }
        }
        ears.onHeard = { [weak self] s in MainActor.assumeIsolated { self?.model.heard(s) } }
        // The voice language: the recogniser follows the setting, robind is told what really listens, and the answers are said
        // with a voice of their language.
        let language = model.language
        ears.tongues = language.tongues
        language.listener = ears
        language.send = { [weak self] in self?.daemon.send($0) }
        ears.onLanguage = { [weak self] locale, why in MainActor.assumeIsolated { self?.model.language.recogniser(running: locale, why: why) } }
        if !flags.testRun && UserDefaults.standard.bool(forKey: AppController.pausedKey) { model.setPaused(true) }
        if !SpeechBackend.usesAnalyzer && !flags.testRun {
            let permission = LegacySpeechPermission()
            permission.changed = { [weak ears] in ears?.enableLegacySpeech($0) }
            model.legacySpeechPermission = permission
            ears.enableLegacySpeech(permission.enabled)
        }
        ears.start()
        openAtLaunch()

        if let t = flags.exitAfter {
            DispatchQueue.main.asyncAfter(deadline: .now() + t) { NSApp.terminate(nil) }
        }
    }

    func applicationWillTerminate(_ n: Notification) {
        if let reviewDictation {
            ears.setPaused(true)
            reviewDictation.close()
        }
        daemon.shutdown()
    }

    func applicationDidResignActive(_ n: Notification) { reviewDictation?.session.focusLost() }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let q = model.saveBeforeQuit() else { return .terminateNow }
        let a = NSAlert()
        a.messageText = q.title
        a.informativeText = q.text
        a.addButton(withTitle: "Cancel")
        a.addButton(withTitle: q.button)
        NSApp.activate()
        return a.runModal() == .alertFirstButtonReturn ? .terminateCancel : .terminateNow
    }

    func applicationDidBecomeActive(_ n: Notification) {
        if model.visible { model.refresh() }
    }

    // MARK: settings

    private func buildSettings() {
        model = SettingsModel(files: flags.testRun ? .test() : .standard())
        model.send = { [weak self] m in self?.daemon.send(m) }
        model.open = { NSWorkspace.shared.open($0) }
        model.reveal = { NSWorkspace.shared.activateFileViewerSelecting([$0]) }
        model.requestMicrophone = { [weak self] in self?.ears.requestMicrophone() }
        model.requestScreen = { ScreenLook.requestIfNeeded() }
        model.requestAccessibility = {
            let opts = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
            if !AXIsProcessTrustedWithOptions(opts), let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                NSWorkspace.shared.open(u)
            }
        }
        model.relaunch = {
            UserDefaults.standard.set(true, forKey: AppController.reopenKey)
            Relaunch.now()
            // Still here: the user chose not to quit.
            UserDefaults.standard.removeObject(forKey: AppController.reopenKey)
        }
        model.restartHelper = { [weak self] done in
            guard let self else { return done(false) }
            self.daemon.restartHelper { done($0) }
        }
        model.pauseChanged = { [weak self] on in
            guard let self else { return }
            if !self.flags.testRun { UserDefaults.standard.set(on, forKey: AppController.pausedKey) }
            self.pauseItem.title = on ? "Resume listening" : "Pause listening"
            self.ears.setPaused(on)
            if on { self.reviewDictation?.session.userPaused() }
            self.presence.paused = on
        }
        model.playSample = { [weak self] in self?.voice.playSample("Hello, I\u{2019}m Robin.") }
        model.readPermissions = { Permissions.read(mail: $0) }
        model.readAgents = { await AgentAlerts.status().map { AgentState(claude: $0.claude, codex: $0.codex, canInstall: $0.canInstall) } }
        model.setAgent = { await AgentAlerts.set($0, on: $1) }
        model.readLogin = {
            switch SMAppService.mainApp.status {
            case .enabled: .on
            case .requiresApproval: .needsApproval
            default: .off
            }
        }
        model.setLogin = { on in
            do { if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() } }
            catch { log("open at login failed: \((error as NSError).code)") }
        }
        model.openLoginSettings = { SMAppService.openSystemSettingsLoginItems() }
        // "Try it" opens the fixed hello with the same checks as a draft of robind, and never tells robind about it.
        model.tryDot = { [weak self] ref, text in await self?.dot.tryOpen(text, ref: ref) ?? .refused }
        model.mailAccounts = { Skills.run("mail.accounts", [:], ActStop(), $0) }
        model.readVoices = { [language = model.language] in VoiceOption.installed(language: language.spokenLanguage) }
        model.readBestVoice = { Voice.voice(nil)?.name ?? "" }
        model.readApps = { InstalledApps.all() }
        model.announce = { text in
            NSAccessibility.post(element: NSApp.mainWindow ?? NSApp as Any, notification: .announcementRequested,
                                 userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
        }
        model.valuesChanged = { [weak self] in self?.applySettings() }
        model.headlineChanged = { [weak self] h in self?.statusLine.title = h.title }
        model.visibleChanged = { [weak self] on in
            guard let self else { return }
            ears?.configureRefinement(model.voiceAccuracy, checkAvailability: on)
            if on {
                levels.use("settings") { [weak self] v in self?.model.hearing(v) }
            } else {
                levels.use("settings", nil)
            }
        }
        model.tryBar = { [weak self] words in self?.barUI.prefill(words) }
        model.openWindow = { [weak self] in self?.settings.open($0) }
        model.tryKey = { [weak self] key, text in self?.applyKey(key == .shortcut ? .open : .talk, text, row: key) ?? false }
        settings = SettingsWindow(model: model, remembers: !flags.testRun)
        settings.installMenu()
        model.refresh()
    }

    /// The parts of the app that follow a setting. The rest is robind's.
    private func applySettings() {
        presence.setAmbient(model.isOn(.ambientHelp))
        ears.pauseMs = model.number(.speechPauseMs)
        hands.pointerSpeed = model.text(.pointerSpeed).flatMap(Hands.PointerSpeed.init) ?? .instant
        ink.keepDrawings = model.isOn(.keepDrawings)
        applySettingsKeys()
        voice.chosen = if case .text(let id) = model.value(.voice) { id } else { nil }
        if model.followVoiceLanguage() { ears.voiceSettingsReceived() }
        ears.configureRefinement(model.voiceAccuracy, checkAvailability: model.visible)
        model.refreshVoices()
        // Not in the test modes, where the screen is not real.
        if model.isOn(.notificationSummaries) && flags.audioFile == nil && flags.screenImage == nil { notifications.start() } else { notifications.stop() }
    }

    private func applySettingsKeys() {
        applyKey(.open, model.text(.shortcut), row: .shortcut)
        applyKey(.talk, model.text(.talkKey), row: .talkKey)
    }

    /// The shortcut or the key to hold, as the file says it. A row says why it was refused.
    @discardableResult
    private func applyKey(_ slot: BarKey, _ text: String?, row: SettingKey) -> Bool {
        switch barUI.applyKey(slot, text) {
        case .on:
            if slot == .open {
                updateOpenItem(barUI.openKey)
                model.shortcutIs(barUI.openKey?.text ?? "")
            }
            return true
        case .refused: model.keyRefused(row, "Another app uses these keys.", text: text ?? "")
        case .notKeys: model.keyRefused(row, "Robin can\u{2019}t use these keys.", text: text ?? "")
        }
        return false
    }

    private func updateOpenItem(_ s: Shortcut?) {
        openItem.keyEquivalent = s?.menuKey ?? ""
        openItem.keyEquivalentModifierMask = NSEvent.ModifierFlags(rawValue: s?.menuMask ?? 0)
    }

    /// Opens by itself after a restart from the window, and once for someone who was never asked for the microphone.
    private func openAtLaunch() {
        guard !flags.testRun else { return }
        let d = UserDefaults.standard
        if d.bool(forKey: AppController.reopenKey) {
            d.removeObject(forKey: AppController.reopenKey)
            settings.open()
        } else if model.permissions.mic == .notAsked && !d.bool(forKey: AppController.shownKey) {
            d.set(true, forKey: AppController.shownKey)
            model.focusHeadlineButton()
            settings.open(.status)
        }
    }

    private func route(_ m: [String: Any]) {
        if model.receive(m) || bar.receive(m) { return }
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
            overlay.newRequest()
            screenLook.capture(id: id, ax: m["ax"] as? Bool ?? false, exclude: m["exclude"] as? [String] ?? [], look: TaskLook(m))
        case "ink":
            guard let id = m["id"] as? String, let marks = m["marks"] as? [[String: Any]] else { return }
            let ttl = m["ttl_ms"] as? Double ?? 8000, add = m["add"] as? Bool ?? false
            let box = MessageDict(["marks": marks])
            let count = marks.count
            // A fixed test screenshot is not the real screen: nothing to snap to.
            let snap = flags.screenImage == nil
            let g = overlay.requestGen
            DispatchQueue.global(qos: .userInteractive).async { [weak self] in
                let raw = box.value["marks"] as? [[String: Any]] ?? []
                let (snapped, n) = snap ? Snapper.snap(raw) : (raw, 0)
                let out = MessageDict(["marks": snapped])
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        // Cleared (Robin, clear / Esc) or a new question started while snapping: stale.
                        guard g == self.overlay.requestGen, !self.choice.isGone(id) else { log("ink \(id) dropped (stale)"); return }
                        log("ink \(id) marks=\(count) snapped=\(n)")
                        self.overlay.draw(id: id, marks: out.value["marks"] as? [[String: Any]] ?? [], snapped: n, ttlMs: ttl, add: add)
                    }
                }
            }
        case "card":
            guard let t = m["text"] as? String else { return }
            overlay.showCard(t, ttlMs: m["ttl_ms"] as? Double ?? 8000, error: m["error"] as? Bool ?? false, id: m["id"] as? String)
        case "card_text":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            overlay.growCard(id: id, t)
        case "act":
            if Hands.pressesEsc(m["action"] as? [String: Any]) { overlay.letEscThrough() }
            // Robin's own click, scroll or drag must reach what is under the bar (Hands refuses a click on a window of Robin's).
            if BarController.reachesScreen((m["action"] as? [String: Any])?["kind"] as? String) { barUI.letClicksThrough() }
            hands.handle(m)
        case "act_cancel":
            if let id = m["id"] as? String { hands.cancel(id) }
        case "choice_card":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            overlay.clear()  // an older answer card or ink would sit where the buttons are, and Esc must reach the choice
            choice.show(id: id, text: t, yes: m["yes"] as? String ?? "Yes", no: m["no"] as? String ?? "No",
                        ttlMs: m["ttl_ms"] as? Double ?? 60000, keys: m["keys"] as? Bool ?? true, clickOnly: m["click_only"] as? Bool ?? false,
                        options: m["options"] as? [String] ?? [], input: m["input"] as? Bool ?? false)
        case "speak":
            guard let id = m["id"] as? String, let t = m["text"] as? String else { return }
            voice.speak(id: id, text: t, lang: m["lang"] as? String)
        case "speak_stop":
            voice.stop()
        case "clear_ink":
            if let kind = m["only"] as? String { ink.remove(only: kind); return }
            overlay.clear()  // a choice card stays: only its own `dismiss_choice` takes it down
        case "dismiss_choice":
            guard let id = m["id"] as? String else { return }
            choice.dismiss(id: id)
        case "dot_draft":
            if let d = DotDraft(m) { dot.draft(d) }
        default: break
        }
    }

    // MARK: menu

    private func buildMenu() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        let img = NSImage(named: "MenuIcon") ?? NSImage(systemSymbolName: "bird", accessibilityDescription: "Robin")
        img?.accessibilityDescription = "Robin"
        img?.isTemplate = true
        statusItem.button?.image = img
        let menu = NSMenu()
        menu.delegate = self
        func add(_ title: String, _ s: Selector, _ key: String = "") {
            menu.addItem(NSMenuItem(title: title, action: s, keyEquivalent: key))
        }
        menu.addItem(statusLine)   // no action: never enabled
        menu.addItem(openItem)
        add("Dictate for Review…", #selector(openReviewDictation))
        menu.addItem(stopItem)
        modelItem.submenu = NSMenu(title: "Model")
        menu.addItem(modelItem)
        add("Settings\u{2026}", #selector(openSettings), ",")
        menu.addItem(.separator())
        menu.addItem(pauseItem)
        menu.addItem(ambientItem)
        menu.addItem(loginItem)
        menu.addItem(.separator())
        add("Restart Robin", #selector(restartApp))
        add("Open audit log", #selector(openAudit))
        menu.addItem(.separator())
        add("Quit Robin", #selector(quitApp), "q")
        for i in menu.items where i.action != nil { i.target = self }
        statusItem.menu = menu
        updateOpenItem(Shortcut(model.text(.shortcut) ?? "ctrl+alt+space"))
    }

    @objc private func openBar() { barUI.open(keyboard: true) }
    @objc private func openReviewDictation() {
        if reviewDictation == nil {
            let review = ReviewDictationPanel(tongues: model.language.tongues, testMode: flags.testRun, listening: ears)
            review.paused = { [weak self] in self?.model.paused ?? true }
            review.session.canRecord = { [weak self] in
                guard let self else { return false }
                return NSApp.isActive && self.daemon.connected && !self.model.paused && !self.barUI.approvalUp()
            }
            review.use = { [weak self] draft in
                guard let self, self.daemon.connected else { return false }
                return self.barUI.prefillReviewedDictation(draft)
            }
            reviewDictation = review
        }
        reviewDictation?.open()
    }
    @objc private func stopTask() { barUI.stopTask() }

    @objc private func modelPicked(_ i: NSMenuItem) {
        let v = i.representedObject as? String
        model.pickTaskModel(v?.isEmpty == false ? v : nil)
        barUI.pickerChanged()
    }

    /// The menu icon says that a task runs, when the mark may be covered or on another display.
    private func updateStatusIcon() {
        guard let base = NSImage(named: "MenuIcon") ?? NSImage(systemSymbolName: "bird", accessibilityDescription: "Robin") else { return }
        let img = taskRunning ? MenuIcon.withDot(base) : base
        img.accessibilityDescription = taskRunning ? "Robin, working" : "Robin"
        img.isTemplate = true
        statusItem.button?.image = img
    }

    @objc private func openSettings() { settings.open() }

    @objc private func togglePause() { model.setPaused(!model.paused) }

    /// Ambient help: Robin listens to room talk and reads the front window's text to offer facts unasked.
    @objc private func toggleAmbient() { model.set(.ambientHelp, .bool(!model.isOn(.ambientHelp))) }

    @objc private func toggleLogin() {
        model.toggleLogin()
    }

    /// Unknown until robind has said it: a press would write the opposite of nothing.
    func validateMenuItem(_ i: NSMenuItem) -> Bool {
        if i === stopItem { return taskRunning }
        return i !== ambientItem || model.state != nil
    }

    @objc private func openAudit() {
        let dir = supportDir()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let f = dir.appendingPathComponent("audit.jsonl")
        if FileManager.default.fileExists(atPath: f.path) { NSWorkspace.shared.activateFileViewerSelecting([f]) }
        else { NSWorkspace.shared.open(dir) }
    }

    @objc private func quitApp() { NSApp.terminate(nil) }

    /// A new Screen Recording permission only takes effect in a new process.
    @objc private func restartApp() { if !model.asksToRestart() { Relaunch.now() } }

    /// What macOS says may have changed since the last look.
    func menuWillOpen(_ menu: NSMenu) {
        model.refreshForMenu()
        statusLine.title = model.headline.title
        ambientItem.state = model.isOn(.ambientHelp) ? .on : .off
        loginItem.state = model.login == .on ? .on : .off
        // Nothing to pick before robind has said what there is.
        let rows = model.taskModels
        modelItem.isHidden = rows.isEmpty
        if let sub = modelItem.submenu { ModelMenu.fill(sub, rows: rows, picked: model.taskModel, target: self, action: #selector(modelPicked(_:))) }
    }
}
