import AppKit

@main
struct RobinMain {
    @MainActor static func main() {
        let app = NSApplication.shared
        let delegate = AppController()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.run()
    }
}

@MainActor
final class AppController: NSObject, NSApplicationDelegate {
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

    func applicationDidFinishLaunching(_ n: Notification) {
        presence = PresenceMark()
        actions = Actions(daemon: daemon)
        front = FrontApp(daemon: daemon)
        buildMenu()

        daemon.onMessage = { [weak self] m in self?.route(m) }
        daemon.onConnect = { [weak self] in self?.front.report() }
        daemon.start(spawn: !flags.noDaemon)

        ears = Ears(daemon: daemon, audioFile: flags.audioFile)
        ears.onStatus = { [weak self] s in DispatchQueue.main.async { self?.statusLine.title = s } }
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
            presence.apply(state: s, label: m["label"] as? String)
        case "action":
            actions.handle(m)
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
    }

    @objc private func openAudit() {
        let dir = supportDir()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let f = dir.appendingPathComponent("audit.jsonl")
        if FileManager.default.fileExists(atPath: f.path) { NSWorkspace.shared.activateFileViewerSelecting([f]) }
        else { NSWorkspace.shared.open(dir) }
    }

    @objc private func quitApp() { NSApp.terminate(nil) }
}
