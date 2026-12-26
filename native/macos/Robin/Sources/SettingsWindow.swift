import AppKit
import SwiftUI

/// The settings window: four tabs over one model, opened from the menu bar.
@MainActor
final class SettingsWindow: NSWindowController, NSWindowDelegate, NSToolbarDelegate, NSMenuItemValidation {
    private let model: SettingsModel
    /// Position, size and tab are kept in UserDefaults. Not in fixture mode.
    private let remembers: Bool
    /// Where the keyboard was before the window opened.
    private var before: NSRunningApplication?
    private static let tabKey = "settingsTab"

    init(model: SettingsModel, remembers: Bool = true, window w: NSWindow = NSWindow(), flat: Bool = false) {
        self.model = model
        self.remembers = remembers
        super.init(window: w)
        w.styleMask = [.titled, .closable, .miniaturizable, .resizable]
        w.isReleasedWhenClosed = false
        w.collectionBehavior = [.moveToActiveSpace]
        w.tabbingMode = .disallowed
        w.backgroundColor = NSColor(Look.back)
        let bar = NSToolbar(identifier: "settings")
        bar.delegate = self
        bar.displayMode = .iconAndLabel
        bar.allowsUserCustomization = false
        w.toolbar = bar
        w.toolbarStyle = .preference
        let host = NSHostingController(rootView: SettingsRoot(model: model, flat: flat))
        host.sizingOptions = []
        w.contentViewController = host
        w.minSize = NSSize(width: 480, height: 400)
        let room = (NSScreen.main?.visibleFrame.height).map { min(720, $0) } ?? 720
        w.setFrame(NSRect(x: 0, y: 0, width: 620, height: max(400, room)), display: false)
        w.center()
        w.delegate = self
        if remembers {
            w.setFrameAutosaveName("settings")
            if let t = UserDefaults.standard.string(forKey: SettingsWindow.tabKey).flatMap(SettingsModel.Tab.init) { model.tab = t }
        }
        select(model.tab)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("made in code") }

    /// `tab` nil: the one from last time, or Status when Robin needs something.
    func open(_ tab: SettingsModel.Tab? = nil) {
        guard let window else { return }
        if let tab { select(tab) } else if !window.isVisible, model.headline.opensStatus { select(.status) }
        let front = NSWorkspace.shared.frontmostApplication
        if front?.processIdentifier != getpid() { before = front }
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
    }

    private func select(_ t: SettingsModel.Tab) {
        if model.tab != t { model.tab = t }
        window?.title = t.title
        window?.toolbar?.selectedItemIdentifier = NSToolbarItem.Identifier(t.rawValue)
        if remembers { UserDefaults.standard.set(t.rawValue, forKey: SettingsWindow.tabKey) }
    }

    // MARK: NSWindowDelegate

    func windowDidChangeOcclusionState(_ n: Notification) {
        guard let window else { return }
        model.setVisible(window.isVisible && window.occlusionState.contains(.visible))
    }

    func windowDidBecomeKey(_ n: Notification) {
        // Back from System Settings, or from the prompt of macOS.
        if model.visible { model.refresh(); model.refreshSlow() }
    }

    func windowWillClose(_ n: Notification) {
        model.windowClosed()
        // An accessory app without a window would keep the keyboard.
        if NSApp.isActive { before?.activate() }
        before = nil
    }

    // MARK: tabs

    private static let tabs = SettingsModel.Tab.allCases.map { NSToolbarItem.Identifier($0.rawValue) }
    func toolbarDefaultItemIdentifiers(_ t: NSToolbar) -> [NSToolbarItem.Identifier] { SettingsWindow.tabs }
    func toolbarAllowedItemIdentifiers(_ t: NSToolbar) -> [NSToolbarItem.Identifier] { SettingsWindow.tabs }
    func toolbarSelectableItemIdentifiers(_ t: NSToolbar) -> [NSToolbarItem.Identifier] { SettingsWindow.tabs }

    func toolbar(_ t: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier, willBeInsertedIntoToolbar f: Bool) -> NSToolbarItem? {
        guard let tab = SettingsModel.Tab(rawValue: id.rawValue) else { return nil }
        let i = NSToolbarItem(itemIdentifier: id)
        i.label = tab.title
        let symbol = switch tab {
        case .status: "waveform.path.ecg"
        case .general: "slider.horizontal.3"
        case .tasks: "checklist"
        case .privacy: "lock"
        }
        i.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tab.title)
        i.target = self
        i.action = #selector(pickTab)
        return i
    }

    @objc private func pickTab(_ i: NSToolbarItem) { SettingsModel.Tab(rawValue: i.itemIdentifier.rawValue).map(select) }

    // MARK: main menu

    /// Robin shows no menu bar, but the keys of these items work while one of its windows has the keyboard.
    func installMenu() {
        let main = NSMenu()
        func menu(_ title: String, _ items: [NSMenuItem]) {
            let m = NSMenu(title: title), i = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            for x in items { m.addItem(x) }
            i.submenu = m
            main.addItem(i)
        }
        func item(_ title: String, _ s: Selector, _ key: String, mine: Bool = false, _ tag: Int = 0) -> NSMenuItem {
            let i = NSMenuItem(title: title, action: s, keyEquivalent: key)
            if mine { i.target = self }
            i.tag = tag
            return i
        }
        menu("Robin", [item("Settings…", #selector(openFromMenu), ",", mine: true), .separator(), item("Quit Robin", #selector(quit), "q", mine: true)])
        menu("Edit", [item("Undo", Selector(("undo:")), "z"), item("Redo", Selector(("redo:")), "Z"), .separator(),
                      item("Cut", #selector(NSText.cut), "x"), item("Copy", #selector(NSText.copy(_:)), "c"),
                      item("Paste", #selector(NSText.paste), "v"), item("Select All", #selector(NSText.selectAll), "a")])
        menu("Window", [item("Close", #selector(closeFromMenu), "w", mine: true), .separator()]
            + SettingsModel.Tab.allCases.enumerated().map { item($1.title, #selector(pickNumber), "\($0 + 1)", mine: true, $0) })
        NSApp.mainMenu = main
    }

    @objc private func openFromMenu() { open() }
    @objc private func quit() { NSApp.terminate(nil) }
    @objc private func closeFromMenu() { window?.performClose(nil) }
    @objc private func pickNumber(_ i: NSMenuItem) { select(SettingsModel.Tab.allCases[i.tag]) }

    /// These keys belong to the settings window: Command-Q while an answer is typed on a card must not quit Robin.
    func validateMenuItem(_ i: NSMenuItem) -> Bool { window?.isKeyWindow == true }
}

struct SettingsRoot: View {
    @ObservedObject var model: SettingsModel
    /// For a picture: a sheet is a window of its own, so it is drawn over this one instead.
    var flat = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                switch model.tab {
                case .status: StatusTab(model: model).onDisappear { model.statusSetup.leave() }
                case .general: GeneralTab(model: model)
                case .tasks: TasksTab(model: model)
                case .privacy: PrivacyTab(model: model)
                }
            }
            .padding(EdgeInsets(top: 16, leading: 20, bottom: 20, trailing: 20))
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .id(model.tab)
        .background(Look.back)
        .sheet(item: flat ? .constant(nil) : $model.sheet) { _ in SheetView(model: model) }
        .overlay {
            if flat, model.sheet != nil {
                ZStack {
                    Color.black.opacity(0.3).ignoresSafeArea()
                    SheetView(model: model).background(Look.back, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                        .overlay { RoundedRectangle(cornerRadius: 16, style: .continuous).strokeBorder(Look.buttonEdge, lineWidth: 0.5) }
                }
            }
        }
    }
}

/// A question with Cancel as the answer of Return and Esc, or the list of names.
struct SheetView: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            if let s = model.sheet, let q = s.question {
                Text(q.title).font(.body.weight(.bold)).accessibilityAddTraits(.isHeader)
                Text(q.text).font(.callout).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    Spacer(minLength: 0)
                    PushButton(q.button) { model.confirm(s) }
                    PushButton("Cancel", accent: true) { model.cancelSheet() }.keyboardShortcut(.defaultAction)
                }
                .padding(.top, 9)
            } else if model.sheet == .names {
                names
            } else if case .provider(let id)? = model.sheet {
                ProviderSheet(setup: model.providerSetup, id: id)
            }
        }
        .foregroundStyle(Look.text)
        .padding(18)
        .frame(width: { if case .provider? = model.sheet { 400 } else { 300 } }())
        .background {
            // One button can have one key: this one gives Esc the same answer.
            Button("Cancel") { model.cancelSheet() }.keyboardShortcut(.cancelAction).opacity(0).accessibilityHidden(true)
        }
    }

    @ViewBuilder private var names: some View {
        Text("Names of people you talk with").font(.body.weight(.bold)).accessibilityAddTraits(.isHeader)
        if let why = model.namesProblem {
            ErrorText(why)
            PushButton("Try again") { model.loadNames() }
        } else if model.names == nil {
            BusyLabel(text: "Checking…")
        }
        if let n = model.names {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 4) {
                    ForEach(n.list, id: \.self) { name in
                        HStack(spacing: 8) {
                            Text(name).font(.body).lineLimit(1).truncationMode(.tail).help(name)
                            Spacer(minLength: 0)
                            PushButton("Forget") { model.sheet = .forget(name) }.accessibilityLabel("Forget \(name)").disabled(!model.live)
                        }
                    }
                    if n.more > 0 { SmallText("\(n.more) more are not shown.") }
                }
                .padding(1)
            }
            .frame(height: min(300, CGFloat(n.list.count) * 28 + (n.more > 0 ? 18 : 0)))
        }
        HStack {
            Spacer(minLength: 0)
            PushButton("Done", accent: true) { model.cancelSheet() }.keyboardShortcut(.defaultAction)
        }
        .padding(.top, 9)
    }
}

// MARK: fixture mode

/// `--settings <tab> --settings-fixture <file>` opens the window from a file. With `--settings-shot <file.png>` it draws the
/// window to a picture instead: nothing appears on the screen and no app loses the keyboard. Neither starts robind, the
/// microphone or any other part of Robin, and neither reads or writes UserDefaults.
@MainActor
struct SettingsFixture {
    var file: String
    var tab = SettingsModel.Tab.status
    var shot: String?
    var size: NSSize?
    /// Pixels per point of the picture.
    var scale = 2
    var dark: Bool?

    /// nil: Robin starts as usual.
    static func parse(_ a: [String]) -> SettingsFixture? {
        func after(_ flag: String) -> String? { a.firstIndex(of: flag).flatMap { $0 + 1 < a.count ? a[$0 + 1] : nil } }
        guard let file = after("--settings-fixture") else { return nil }
        let n = after("--settings-size")?.split(separator: "x").compactMap { Double($0) } ?? []
        return SettingsFixture(file: file, tab: after("--settings").flatMap(SettingsModel.Tab.init) ?? .status, shot: after("--settings-shot"),
                               size: n.count == 2 ? NSSize(width: n[0], height: n[1]) : nil, scale: after("--settings-scale") == "1" ? 1 : 2,
                               dark: after("--appearance").map { $0 == "dark" })
    }

    func run() -> Never {
        let model: SettingsModel
        do { model = try SettingsModel.fixture(Data(contentsOf: URL(fileURLWithPath: file))) } catch {
            FileHandle.standardError.write(Data("can't use \(file): \(error)\n".utf8))
            exit(1)
        }
        model.tab = tab
        let app = NSApplication.shared
        app.setActivationPolicy(shot == nil ? .accessory : .prohibited)
        if let dark { app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua) }
        let c = SettingsWindow(model: model, remembers: false, window: shot == nil ? NSWindow() : ShotWindow(scale: scale), flat: shot != nil)
        if let size, let w = c.window { w.setFrame(NSRect(origin: w.frame.origin, size: size), display: false) }
        guard let shot, let w = c.window else {
            c.installMenu()
            c.open(tab)
            app.run()
            exit(0)
        }
        w.layoutIfNeeded()
        // SwiftUI lays out and draws in the next turns of the run loop.
        RunLoop.main.run(until: Date().addingTimeInterval(0.6))
        do { try draw(w).write(to: URL(fileURLWithPath: shot)) } catch {
            FileHandle.standardError.write(Data("can't write \(shot)\n".utf8))
            exit(1)
        }
        exit(0)
    }

    /// The whole window with its title bar.
    private func draw(_ w: NSWindow) throws -> Data {
        guard let v = w.contentView?.superview,
              let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(v.bounds.width) * scale, pixelsHigh: Int(v.bounds.height) * scale,
                                         bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
        else { throw CocoaError(.fileWriteUnknown) }
        rep.size = v.bounds.size
        v.cacheDisplay(in: v.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        return png
    }
}

/// Drawn as the window with the keyboard, which it never is, on a display with `scale` pixels per point.
private final class ShotWindow: NSWindow {
    private var scale = 2
    convenience init(scale: Int) {
        self.init()
        self.scale = scale
    }
    override var backingScaleFactor: CGFloat { CGFloat(scale) }
    override var isKeyWindow: Bool { true }
    override var isMainWindow: Bool { true }
}
