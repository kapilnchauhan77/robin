import AppKit
import ApplicationServices
import ScreenCaptureKit

/// Quartz (global, top-left origin) ⇄ AppKit (bottom-left origin of the primary screen).
enum Coords {
    static var primaryHeight: CGFloat { NSScreen.screens.first?.frame.height ?? 0 }
    static func toAppKit(_ r: CGRect) -> CGRect {
        CGRect(x: r.minX, y: primaryHeight - r.minY - r.height, width: r.width, height: r.height)
    }
    static func toQuartz(_ p: CGPoint) -> CGPoint { CGPoint(x: p.x, y: primaryHeight - p.y) }
    static func displayID(_ s: NSScreen) -> CGDirectDisplayID {
        (s.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value ?? CGMainDisplayID()
    }
}

/// One window as the window server lists it, front to back. Reading the list needs no permission.
struct ScreenWindow: Equatable, Sendable {
    var id: Int
    var pid: pid_t
    /// The process, as macOS names it: `SecurityAgent`.
    var owner = ""
    var layer = 0
    /// Quartz points.
    var frame: CGRect

    static func all() -> [ScreenWindow] {
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
        return list.compactMap { w in
            guard let id = w[kCGWindowNumber as String] as? Int, let pid = w[kCGWindowOwnerPID as String] as? Int,
                  let b = w[kCGWindowBounds as String] as? [String: Any], let r = CGRect(dictionaryRepresentation: b as CFDictionary),
                  (w[kCGWindowAlpha as String] as? Double ?? 1) > 0 else { return nil }
            return ScreenWindow(id: id, pid: pid_t(pid), owner: w[kCGWindowOwnerName as String] as? String ?? "",
                                layer: w[kCGWindowLayer as String] as? Int ?? 0, frame: r)
        }
    }

    /// Big enough to be one that a user works in.
    var ordinary: Bool { layer == 0 && frame.width > 40 && frame.height > 40 }

    /// The window of this app that lies in front of its others.
    static func front(of pid: pid_t?, _ all: [ScreenWindow]) -> ScreenWindow? { all.first { $0.pid == pid && $0.ordinary } }

    /// The displays, in Quartz points.
    @MainActor static func displays() -> [CGRect] { NSScreen.screens.map { CGDisplayBounds(Coords.displayID($0)) } }

    /// A macOS alert is up: a question for a password or a permission, or that an app stopped. These processes have a
    /// window only while they ask something.
    static func alert(_ all: [ScreenWindow]) -> Bool {
        all.contains { alertProcesses.contains($0.owner) && $0.frame.width > 40 && $0.frame.height > 40 }
    }
    private static let alertProcesses: Set<String> = ["UserNotificationCenter", "CoreServicesUIAgent", "SecurityAgent", "coreautha", "coreauthd", "universalAccessAuthWarn"]
}

/// Image bytes handed from the capture task to the main actor; never mutated.
struct Shot: @unchecked Sendable { let image: CGImage }

/// Answers `capture_screen`: the display the pointer is on (with `ax`, the display with the front app's window), without
/// Robin's own windows, about 1280 px wide.
/// The image goes to robind in the message itself. It is never written to disk and never logged.
@MainActor
final class ScreenLook {
    private let fixedImage: String?
    nonisolated static let maxWidth = 1280
    /// Sends `screen`. It is called from any thread.
    var answer: @Sendable ([String: Any]) -> Void
    /// Reads the elements of the app in front, which can be another one at each call.
    var walk: (_ display: CGRect, _ pid: pid_t?) async -> AXWalk = { await AXSnapshot.start(display: $0, pid: $1, reach: .task).value }
    /// Takes the picture for a look of a task.
    lazy var picture: (_ screen: NSScreen, _ task: String, _ exclude: [String], _ width: Int?) async throws -> Taken = { [unowned self] in try await take($0, $1, $2, $3) }
    /// Counts the connections to robind: the next one uses the names of tasks and looks again.
    private var connection = 0
    var windows: () -> [ScreenWindow] = { ScreenWindow.all() }
    var frontPid: () -> pid_t? = { NSWorkspace.shared.frontmostApplication?.processIdentifier }
    var accessibilityTrusted: () -> Bool = { AXIsProcessTrusted() }
    /// Every name of a running app. None: it is not there.
    var names: (pid_t?) -> AppNames = { $0.flatMap(NSRunningApplication.init(processIdentifier:)).map { AppNames($0) } ?? AppNames(name: "") }
    private let listener = ChangeListener()
    private var listening = 0
    /// What there is to capture, for the task that asked last. macOS takes long to list it.
    private var listed: (task: String, windows: [Int], content: SCShareableContent)?

    init(daemon: Daemon, fixedImage: String?) {
        self.fixedImage = fixedImage
        answer = { daemon.send($0) }
    }

    static var screenAllowed: Bool { CGPreflightScreenCaptureAccess() }

    /// Asks for Screen Recording if it is not granted: the button in Settings, and nothing else. macOS shows its prompt
    /// only once per app.
    static func requestIfNeeded() {
        if !screenAllowed { log("screen recording not granted: asking"); _ = CGRequestScreenCaptureAccess() }
    }

    /// Ordinary windows of other apps on this display (Quartz points), per the window server. This list needs no
    /// permission, so it tells a capture that could only see the wallpaper from a desktop that is really empty.
    nonisolated static func otherWindows(on bounds: CGRect) -> Int {
        guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]
        else { return 0 }
        let me = Int(getpid())
        return list.filter { w in
            guard (w[kCGWindowLayer as String] as? Int) == 0, (w[kCGWindowOwnerPID as String] as? Int) != me,
                  let b = w[kCGWindowBounds as String] as? [String: Any], let r = CGRect(dictionaryRepresentation: b as CFDictionary)
            else { return false }
            return r.width > 40 && r.height > 40 && r.intersects(bounds)
        }.count
    }

    /// The screen holding most of the app's front window, per the window server (needs no permission). Nil when the
    /// app has no ordinary window on screen.
    static func screenHolding(pid: pid_t?) -> NSScreen? {
        guard let pid, pid != getpid(),
              let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]
        else { return nil }
        // The list runs front to back: the app's first ordinary window is its front window.
        guard let win = list.lazy.compactMap({ w -> CGRect? in
            guard (w[kCGWindowLayer as String] as? Int) == 0, (w[kCGWindowOwnerPID as String] as? Int) == Int(pid),
                  let b = w[kCGWindowBounds as String] as? [String: Any], let r = CGRect(dictionaryRepresentation: b as CFDictionary),
                  r.width > 40, r.height > 40 else { return nil }
            return r
        }).first else { return nil }
        func area(_ s: NSScreen) -> CGFloat {
            let i = CGDisplayBounds(Coords.displayID(s)).intersection(win)
            return i.isNull ? 0 : i.width * i.height
        }
        return NSScreen.screens.filter { area($0) > 0 }.max { area($0) < area($1) }
    }

    /// One of an app's names is on the user's list.
    nonisolated static func ignored(_ names: [String?], _ list: [String]) -> Bool {
        names.contains { n in list.contains { sameName($0, n ?? "") } }
    }

    /// `look`: what a task asks for. Without one a look is answered at once, with a picture `maxWidth` wide.
    func capture(id: String, ax: Bool = false, axOnly: Bool = false, exclude: [String] = [], look: TaskLook = TaskLook()) {
        if ax, !axOnly, let task = look.task {
            if look.allowsFrontWindow(id: id) { return captureFrontWindow(id, task, exclude) }
            return capture(id, task, exclude, look)
        }
        let pointer = NSEvent.mouseLocation
        // A task (ax) looks at the display with the front app's window, where it acts and where the element walk reads;
        // a question looks at the display the pointer is on.
        let underPointer = NSScreen.screens.first { NSMouseInRect(pointer, $0.frame, false) } ?? NSScreen.main ?? NSScreen.screens[0]
        let screen = (ax ? ScreenLook.screenHolding(pid: NSWorkspace.shared.frontmostApplication?.processIdentifier) : nil) ?? underPointer
        let did = Coords.displayID(screen)
        let bounds = CGDisplayBounds(did)  // Quartz points
        let front = names(frontPid())
        let q = Coords.toQuartz(pointer)
        let walk: Task<AXWalk, Never>? = ax
            ? AXSnapshot.start(display: bounds, pid: NSWorkspace.shared.frontmostApplication?.processIdentifier,
                               reach: axOnly ? .window : .app) : nil
        var base: [String: Any] = [
            "type": "screen", "id": id,
            "display": ["x": bounds.minX, "y": bounds.minY, "w": bounds.width, "h": bounds.height],
            "scale": screen.backingScaleFactor, "pointer": ["x": q.x, "y": q.y], "front_app": front.name, "names": front.all,
        ]
        // P5 ambient glance: the front window's text elements only. No screenshot, and the element references are not
        // kept (a running task's snapshot stays as it was). Never Robin's own windows.
        if axOnly {
            guard let walk, NSWorkspace.shared.frontmostApplication?.processIdentifier != getpid() else {
                return fail(id, "no_window", base)
            }
            Task { @MainActor in
                let w = await walk.value
                var b = base
                b["elements"] = w.rows.enumerated().map { $1.json("e\($0 + 1)") }
                if let t = w.title, !t.isEmpty { b["window_title"] = t }
                if let f = w.frame { b["window_frame"] = ["x": f.minX.rounded(), "y": f.minY.rounded(), "w": f.width.rounded(), "h": f.height.rounded()] }
                if !w.trusted { b["error"] = "ax_denied" }
                self.answer(b)
            }
            return
        }
        if let path = fixedImage {
            // Test mode: a fixed screenshot stands in for the display under the pointer. ROBIN_TEST_SCREEN plays the
            // permission cases: "denied" (not granted), "wallpaper" (granted, but this process only sees the desktop).
            let play = ProcessInfo.processInfo.environment["ROBIN_TEST_SCREEN"]
            if play == "denied" { return fail(id, "denied", base) }
            guard let src = NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
                return fail(id, "bad_image", base)
            }
            if play == "wallpaper" { base["sc_windows"] = 0; base["cg_windows"] = 3 }
            base["t_captured"] = nowMs()
            return send(Shot(image: src), base, walk)
        }
        guard ScreenLook.screenAllowed else { return fail(id, "denied", base) }
        let pxW = Int(bounds.width * screen.backingScaleFactor)
        let pxH = Int(bounds.height * screen.backingScaleFactor)
        Task { @MainActor in
            do {
                let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                guard let display = content.displays.first(where: { $0.displayID == did }) else {
                    return self.fail(id, "no_display", base)
                }
                base["sc_windows"] = ScreenLook.windows(content, on: display.frame)
                base["cg_windows"] = ScreenLook.otherWindows(on: bounds)
                let filter = SCContentFilter(display: display, excludingApplications: hidden(content, exclude), exceptingWindows: [])
                let cfg = SCStreamConfiguration()
                let w = min(ScreenLook.maxWidth, pxW)
                cfg.width = w
                cfg.height = max(1, Int((Double(pxH) * Double(w) / Double(max(1, pxW))).rounded()))
                cfg.showsCursor = true
                let img = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg)
                base["t_captured"] = nowMs()
                self.send(Shot(image: img), base, walk)
            } catch {
                log("screen capture failed: \(error.localizedDescription)")
                self.fail(id, ScreenLook.screenAllowed ? "capture_failed" : "denied", base)
            }
        }
    }

    // MARK: a look of a task

    /// robind is gone. No look of its tasks is answered any more.
    func daemonGone() { connection += 1 }

    /// A fresh snapshot for Cmd-T. It has no element references and leaves the task's element store alone.
    private func captureFrontWindow(_ id: String, _ task: String, _ exclude: [String]) {
        var reply: [String: Any] = ["type": "screen", "id": id, "task": task, "snapshot": "front_window"]
        guard accessibilityTrusted() else {
            reply["ax_error"] = "denied"
            return answer(reply)
        }
        guard let pid = frontPid(), pid > 0, pid != getpid() else { return fail(id, "changed", reply) }
        let all = windows()
        let app = names(pid)
        guard let window = ScreenWindow.front(of: pid, all), window.id > 0,
              !app.name.isEmpty, !app.bundleID.isEmpty, frontPid() == pid else { return fail(id, "changed", reply) }
        let aliases = app.all
        guard !ScreenLook.ignored(aliases, exclude) else { return fail(id, "ignored_app", reply) }
        reply.merge(["front_app": app.name, "names": aliases, "bundle_id": app.bundleID,
                     "pid": Int(pid), "window": window.id, "alert": ScreenWindow.alert(all)]) { _, fresh in fresh }
        answer(reply)
    }

    /// The display with the front app's window, or the one the pointer is on.
    private func display() -> NSScreen {
        let pointer = NSEvent.mouseLocation
        return ScreenLook.screenHolding(pid: frontPid()) ?? NSScreen.screens.first { NSMouseInRect(pointer, $0.frame, false) } ?? NSScreen.main ?? NSScreen.screens[0]
    }

    private func capture(_ id: String, _ task: String, _ exclude: [String], _ look: TaskLook) {
        let asked = connection
        Task { @MainActor in
            var shot: Task<Taken, Error>?
            defer { shot?.cancel() }
            @MainActor func read(_ likely: Bool) async -> AXWalk {
                let screen = display(), pid = frontPid()
                // Both take their time from the same moment. A picture that nobody needs is not encoded.
                shot?.cancel()
                shot = likely && look.picture != .no ? Task { try await self.picture(screen, task, exclude, look.width) } : nil
                return await walk(CGDisplayBounds(Coords.displayID(screen)), pid)
            }
            var w: AXWalk, settled: TaskScreen.Settled?, waited = 0.0
            if let ask = look.settle {
                let own = ask.own.flatMap { ElementStore.shared.entry($0, task: task) }?.el
                let field = own.map(AXKey.init)
                listening += 1
                let s = Settle(ask: ask, before: ElementStore.shared.last(task: task), own: own,
                               signs: { let pid = self.frontPid(); return await Task.detached { Settle.Signs.read(MacAX(wait: 0.03), pid, own: field) }.value },
                               noticed: { self.listener.changed(self.frontPid()) },
                               walk: { await read($0) })
                let end = await s.run()
                (w, settled, waited) = (end.walk, end.settled, end.waited)
                listening -= 1
                if listening == 0 { listener.stop() }
            } else {
                w = await read(true)
            }
            guard asked == connection else { return }
            let screen = display(), bounds = CGDisplayBounds(Coords.displayID(screen)), all = windows(), pid = frontPid()
            let app = names(pid), q = Coords.toQuartz(NSEvent.mouseLocation)
            var m: [String: Any] = [
                "type": "screen", "id": id,
                "display": ["x": bounds.minX, "y": bounds.minY, "w": bounds.width, "h": bounds.height],
                "scale": screen.backingScaleFactor, "pointer": ["x": q.x, "y": q.y], "front_app": app.name, "names": app.all,
            ]
            ScreenLook.add(w, task: task, to: &m)
            var t = TaskScreen(task: task, pid: pid.map(Int.init), bundleID: pid.flatMap(NSRunningApplication.init(processIdentifier:))?.bundleIdentifier, window: ScreenWindow.front(of: pid, all)?.id,
                               hash: w.hash(), cut: w.cut, settled: settled, waitedMs: waited, walkMs: Double(w.ms), alert: ScreenWindow.alert(all), menus: w.menus)
            t.running = running(all, exclude)
            var image: Shot?
            if look.picture == .yes || look.picture == .auto && ScreenLook.needsPicture(w) {
                do {
                    let got = try await (shot ?? Task { try await self.picture(screen, task, exclude, look.width) }).value
                    image = got.shot
                    t.crop = got.crop
                    m.merge(got.fields) { $1 }
                } catch {
                    let why = (error as? HErr)?.msg ?? (ScreenLook.screenAllowed ? "capture_failed" : "denied")
                    log("look \(id) without a picture: \(why)")
                    m["error"] = why
                }
            }
            guard asked == connection else { return }
            m.merge(t.fields) { $1 }
            log("look \(id) elements=\(w.rows.count) cut=\(w.cut) walk=\(w.ms) waited=\(Int(waited)) settled=\(settled?.rawValue ?? "-") picture=\(image != nil)")
            guard let image else { return self.answer(m) }
            self.encodeAndSend(image, m, width: look.width ?? ScreenLook.maxWidth)
        }
    }

    struct Taken: @unchecked Sendable {
        let shot: Shot
        var crop: CGRect?
        /// What `screen` says of the picture.
        var fields: [String: Any] = [:]
    }

    /// The front window with its dialogs and menus, or the whole display when that saves little.
    private func take(_ screen: NSScreen, _ task: String, _ exclude: [String], _ width: Int?) async throws -> Taken {
        if let path = fixedImage {
            if ProcessInfo.processInfo.environment["ROBIN_TEST_SCREEN"] == "denied" { throw HErr("denied") }
            guard let src = NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else { throw HErr("bad_image") }
            return Taken(shot: Shot(image: src), fields: ["t_captured": nowMs()])
        }
        guard ScreenLook.screenAllowed else { throw HErr("denied") }
        let did = Coords.displayID(screen), bounds = CGDisplayBounds(did), all = windows()
        // A window that is not in the list could be one of an app that must stay out.
        let ids = all.map(\.id).sorted()
        let content: SCShareableContent
        if let l = listed, l.task == task, l.windows == ids { content = l.content } else {
            content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            listed = (task, ids, content)
        }
        try Task.checkCancellation()
        guard let display = content.displays.first(where: { $0.displayID == did }) else { throw HErr("no_display") }
        let filter = SCContentFilter(display: display, excludingApplications: hidden(content, exclude), exceptingWindows: [])
        let crop = ScreenLook.crop(all, pid: frontPid(), display: bounds)
        let size = ScreenLook.captureSize(crop: crop, display: bounds, scale: screen.backingScaleFactor, width: width ?? ScreenLook.maxWidth)
        let cfg = SCStreamConfiguration()
        if let crop { cfg.sourceRect = crop.offsetBy(dx: -bounds.minX, dy: -bounds.minY) }
        (cfg.width, cfg.height) = (size.w, size.h)
        cfg.showsCursor = true
        let img = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg)
        return Taken(shot: Shot(image: img), crop: crop,
                     fields: ["t_captured": nowMs(), "sc_windows": ScreenLook.windows(content, on: display.frame), "cg_windows": ScreenLook.otherWindows(on: bounds)])
    }

    /// Robin itself and the user's ignored apps, also when they are only visible behind the front one.
    private func hidden(_ content: SCShareableContent, _ exclude: [String]) -> [SCRunningApplication] {
        content.applications.filter { app in
            if app.processID == getpid() || exclude.isEmpty { return app.processID == getpid() }
            return ScreenLook.ignored([app.applicationName] + names(app.processID).all, exclude)
        }
    }

    /// Granted after launch, macOS still gives this process the wallpaper only, with no windows in its list. robind
    /// compares this count with `otherWindows` and asks for a restart instead of asking the model.
    private static func windows(_ content: SCShareableContent, on display: CGRect) -> Int {
        content.windows.filter {
            $0.isOnScreen && $0.windowLayer == 0 && $0.owningApplication?.processID != getpid()
                && $0.frame.width > 40 && $0.frame.height > 40 && $0.frame.intersects(display)
        }.count
    }

    /// What a task's capture asks for: the crop, or the whole display.
    nonisolated static func captureSize(crop: CGRect?, display: CGRect, scale: CGFloat, width: Int) -> (w: Int, h: Int) {
        size(crop ?? display, scale: scale, width: width, of: display)
    }

    /// The pixels of a picture of this part of the screen: never more than there are. A part of `display` has the scale of
    /// the picture of the whole display and a width of whole JPEG blocks of 8 pixels (not less than one pixel), so it is
    /// never larger than the same part of that picture.
    nonisolated static func size(_ part: CGRect, scale: CGFloat, width: Int, of display: CGRect? = nil) -> (w: Int, h: Int) {
        var w = max(1, min(CGFloat(width), part.width * scale))
        if let display, part.size != display.size, display.width > 0 {
            w = part.width * min(CGFloat(width), display.width * scale) / display.width
            let blocks = (w / 8).rounded(.down) * 8
            w = blocks > 0 ? blocks : max(1, w)
        }
        return (Int(w.rounded()), max(1, Int((part.height * w / max(1, part.width)).rounded())))
    }

    /// The front window of the app and what it has on top of it. nil: the whole display, which is hardly more, or on
    /// which macOS asks something.
    nonisolated static func crop(_ all: [ScreenWindow], pid: pid_t?, display: CGRect) -> CGRect? {
        guard !ScreenWindow.alert(all), let front = ScreenWindow.front(of: pid, all) else { return nil }
        var part = front.frame
        // Front to back. The icons in the menu bar are windows of their apps too.
        for w in all.prefix(while: { $0 != front }) where w.pid == pid && w.layer != Int(CGWindowLevelForKey(.statusWindow)) { part = part.union(w.frame) }
        part = part.intersection(display).integral
        guard part.width > 1, part.height > 1, part.width * part.height < display.width * display.height * 0.85 else { return nil }
        return part
    }

    /// The list alone does not tell enough of the window: few controls, some of them missing or nameless, or a large part
    /// where there is something else.
    nonisolated static func needsPicture(_ w: AXWalk) -> Bool {
        let controls = w.rows.filter { $0.role != "AXStaticText" && $0.layer != .menubar }
        if w.cut || controls.filter(\.enabled).count < 12 { return true }
        if controls.filter({ $0.label.isEmpty }).count * 3 > controls.count { return true }
        guard let f = w.frame, f.width > 0, f.height > 0 else { return false }
        // The largest area without an element, on a grid of 20 by 20.
        let n = 20
        var free = [Int](repeating: 0, count: n), largest = 0
        for y in 0..<n {
            for x in 0..<n {
                let cell = CGRect(x: f.minX + f.width * CGFloat(x) / 20, y: f.minY + f.height * CGFloat(y) / 20, width: f.width / 20, height: f.height / 20)
                free[x] = w.rows.contains { $0.frame.intersects(cell) } ? 0 : free[x] + 1
            }
            for x in 0..<n where free[x] > 0 {
                var h = free[x]
                for end in x..<n where free[end] > 0 {
                    h = min(h, free[end])
                    largest = max(largest, h * (end - x + 1))
                    if end + 1 < n, free[end + 1] == 0 { break }
                }
            }
        }
        return largest * 4 > n * n
    }

    /// The running apps with a window, without the ones the user wants ignored.
    private func running(_ all: [ScreenWindow], _ exclude: [String]) -> [String] {
        Set(all.filter { $0.ordinary && $0.pid != getpid() }.map(\.pid)).map { names($0) }
            .filter { !$0.name.isEmpty && !ScreenLook.ignored($0.all, exclude) }.map(\.name).sorted()
    }

    /// Keeps the elements, and puts what was read of the front window into the message.
    private static func add(_ w: AXWalk, task: String? = nil, to m: inout [String: Any]) {
        (m["snapshot"], m["elements"]) = ElementStore.shared.replace(w, task: task)
        if w.cut { m["elements_cut"] = true }
        if let d = w.document { m["document"] = d }
        if let r = w.focusedRole { m["focused_role"] = r }
        if let t = w.title, !t.isEmpty { m["window_title"] = t }
        if let f = w.frame { m["window_frame"] = ["x": f.minX.rounded(), "y": f.minY.rounded(), "w": f.width.rounded(), "h": f.height.rounded()] }
        if !w.trusted { m["ax_error"] = "denied" }
    }

    private func fail(_ id: String, _ why: String, _ base: [String: Any]) {
        var m = base
        m["error"] = why
        answer(m)
    }

    /// With `ax`, waits for the element walk (it ran while the screen was captured), stores the references, and adds
    /// `elements` and `snapshot`.
    private func send(_ shot: Shot, _ base: [String: Any], _ walk: Task<AXWalk, Never>?) {
        guard let walk else { return encodeAndSend(shot, base) }
        Task { @MainActor in
            let w = await walk.value
            var b = base
            ScreenLook.add(w, to: &b)
            log("ax snapshot elements=\(w.rows.count) ms=\(w.ms)\(w.empty.map { " empty=\($0)" } ?? "")")
            self.encodeAndSend(shot, b)
        }
    }

    /// Scales to at most `width` pixels and encodes JPEG off the main thread, then sends.
    private func encodeAndSend(_ shot: Shot, _ base: [String: Any], width: Int = ScreenLook.maxWidth) {
        let box = MessageDict(base)
        let answer = self.answer
        DispatchQueue.global(qos: .userInitiated).async {
            var m = box.value
            // The whole message must stay under the 1 MiB frame limit: the elements take their share.
            let extra = (m["elements"]).flatMap { try? JSONSerialization.data(withJSONObject: $0).count } ?? 0
            let maxBytes = min(700_000, (1_040_000 - extra - 3000) * 3 / 4)
            guard let (data, w, h) = ScreenLook.jpeg(shot.image, maxBytes: maxBytes, maxWidth: width) else {
                m["error"] = "encode_failed"; answer(m); return
            }
            m["image_b64"] = data.base64EncodedString()
            m["media_type"] = "image/jpeg"
            m["width"] = w
            m["height"] = h
            answer(m)
        }
    }

    nonisolated static func jpeg(_ src: CGImage, maxBytes: Int = 700_000, maxWidth: Int = maxWidth) -> (Data, Int, Int)? {
        var img = src
        if src.width > maxWidth {
            let w = maxWidth, h = max(1, Int((Double(src.height) * Double(maxWidth) / Double(src.width)).rounded()))
            guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return nil }
            ctx.interpolationQuality = .high
            ctx.draw(src, in: CGRect(x: 0, y: 0, width: w, height: h))
            guard let s = ctx.makeImage() else { return nil }
            img = s
        }
        let rep = NSBitmapImageRep(cgImage: img)
        // Keep the message well under the 1 MiB frame limit (base64 adds a third).
        for q in [0.7, 0.5, 0.35] {
            if let d = rep.representation(using: .jpeg, properties: [.compressionFactor: q]), d.count < maxBytes {
                return (d, img.width, img.height)
            }
        }
        return nil
    }
}

/// A JSON dictionary handed between queues; never mutated after creation.
struct MessageDict: @unchecked Sendable { let value: [String: Any]; init(_ v: [String: Any]) { value = v } }

/// Snaps marks to the smallest real UI element around their centre (needs Accessibility, never requested silently).
enum Snapper {
    static var allowed: Bool { AXIsProcessTrusted() }

    private static let controls: Set<String> = [
        "AXButton", "AXTextField", "AXSearchField", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton",
        "AXLink", "AXComboBox", "AXSlider", "AXMenuItem", "AXMenuBarItem", "AXTab", "AXCell", "AXRow", "AXImage",
        "AXStaticText", "AXDisclosureTriangle", "AXIncrementor", "AXTextArea", "AXSegmentedControl",
    ]

    private static func frame(_ el: AXUIElement) -> CGRect? {
        var pos: CFTypeRef?, size: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, kAXPositionAttribute as CFString, &pos) == .success,
              AXUIElementCopyAttributeValue(el, kAXSizeAttribute as CFString, &size) == .success,
              let pv = pos, let sv = size else { return nil }
        var p = CGPoint.zero, s = CGSize.zero
        guard AXValueGetValue(pv as! AXValue, .cgPoint, &p), AXValueGetValue(sv as! AXValue, .cgSize, &s) else { return nil }
        return CGRect(origin: p, size: s)
    }

    private static func role(_ el: AXUIElement) -> String {
        var r: CFTypeRef?
        AXUIElementCopyAttributeValue(el, kAXRoleAttribute as CFString, &r)
        return (r as? String) ?? ""
    }

    private static func parent(_ el: AXUIElement) -> AXUIElement? {
        var p: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, kAXParentAttribute as CFString, &p) == .success, let v = p else { return nil }
        return (v as! AXUIElement)
    }

    /// Picks the element frame for one model box (Quartz points), or nil to keep the model's box.
    /// Pure choice over (role, frame) candidates, innermost first.
    static func choose(box: CGRect, candidates: [(String, CGRect)]) -> CGRect? {
        let c = CGPoint(x: box.midX, y: box.midY)
        let boxArea = max(box.width, 16) * max(box.height, 16)
        for (role, f) in candidates {
            guard f.width >= 4, f.height >= 4, f.insetBy(dx: -2, dy: -2).contains(c) else { continue }
            let ratio = (f.width * f.height) / boxArea
            if controls.contains(role) && ratio >= 0.15 && ratio <= 4 { return f }
            if ratio > 4 { return nil }  // walked out to a container: the model's box is better
        }
        return nil
    }

    /// Returns the marks with snapped frames, and how many were snapped. Runs AX calls; call off the main thread.
    static func snap(_ marks: [[String: Any]]) -> ([[String: Any]], Int) {
        guard allowed else { return (marks, 0) }
        let sys = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(sys, 0.25)
        var n = 0
        let me = getpid()
        let out = marks.map { m -> [String: Any] in
            // With `el` it is known which element is meant.
            guard let kind = m["kind"] as? String, !["label", "note", "path"].contains(kind), m["el"] == nil,
                  let x = m["x"] as? Double, let y = m["y"] as? Double,
                  let w = m["w"] as? Double, let h = m["h"] as? Double else { return m }
            let box = CGRect(x: x, y: y, width: w, height: h)
            var hit: AXUIElement?
            guard AXUIElementCopyElementAtPosition(sys, Float(box.midX), Float(box.midY), &hit) == .success, var el = hit else { return m }
            var pid: pid_t = 0
            AXUIElementGetPid(el, &pid)
            if pid == me { return m }
            var cands: [(String, CGRect)] = []
            for _ in 0..<5 {
                if let f = frame(el) { cands.append((role(el), f)) }
                guard let p = parent(el) else { break }
                el = p
            }
            guard let f = choose(box: box, candidates: cands) else { return m }
            n += 1
            var s = m
            s["x"] = f.minX; s["y"] = f.minY; s["w"] = f.width; s["h"] = f.height
            return s
        }
        return (out, n)
    }
}
