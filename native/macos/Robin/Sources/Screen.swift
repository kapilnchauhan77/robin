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
private struct Shot: @unchecked Sendable { let image: CGImage }

/// Answers `capture_screen`: the display the pointer is on (with `ax`, the display with the front app's window), without
/// Robin's own windows, about 1280 px wide.
/// The image goes to robind in the message itself. It is never written to disk and never logged.
@MainActor
final class ScreenLook {
    private let daemon: Daemon
    private let fixedImage: String?
    nonisolated static let maxWidth = 1280

    init(daemon: Daemon, fixedImage: String?) {
        self.daemon = daemon
        self.fixedImage = fixedImage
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
        let list = list.map(plainName)
        return names.contains { n in list.contains { $0.caseInsensitiveCompare(plainName(n ?? "")) == .orderedSame } }
    }

    /// `look`: what a task asks for. Not used yet: every look is answered at once, with a picture `maxWidth` wide.
    func capture(id: String, ax: Bool = false, axOnly: Bool = false, exclude: [String] = [], look: TaskLook = TaskLook()) {
        let pointer = NSEvent.mouseLocation
        // A task (ax) looks at the display with the front app's window, where it acts and where the element walk reads;
        // a question looks at the display the pointer is on.
        let underPointer = NSScreen.screens.first { NSMouseInRect(pointer, $0.frame, false) } ?? NSScreen.main ?? NSScreen.screens[0]
        let screen = (ax ? ScreenLook.screenHolding(pid: NSWorkspace.shared.frontmostApplication?.processIdentifier) : nil) ?? underPointer
        let did = Coords.displayID(screen)
        let bounds = CGDisplayBounds(did)  // Quartz points
        let front = plainName(NSWorkspace.shared.frontmostApplication?.localizedName ?? "")
        let q = Coords.toQuartz(pointer)
        let walk: Task<AXWalk, Never>? = ax
            ? AXSnapshot.start(display: bounds, pid: NSWorkspace.shared.frontmostApplication?.processIdentifier,
                               reach: axOnly ? .window : look.task == nil ? .app : .task) : nil
        var base: [String: Any] = [
            "type": "screen", "id": id,
            "display": ["x": bounds.minX, "y": bounds.minY, "w": bounds.width, "h": bounds.height],
            "scale": screen.backingScaleFactor, "pointer": ["x": q.x, "y": q.y], "front_app": front,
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
                self.daemon.send(b)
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
                // Robin itself and the user's ignored apps, also when they are only visible behind the front one.
                let hidden = content.applications.filter { app in
                    let names = [app.applicationName, NSRunningApplication(processIdentifier: app.processID)?.localizedName]
                    return app.processID == getpid() || ScreenLook.ignored(names, exclude)
                }
                // Granted after launch, macOS still gives this process the wallpaper only, with no windows in its
                // list. robind compares the two counts and asks for a restart instead of asking the model.
                let df = display.frame
                base["sc_windows"] = content.windows.filter {
                    $0.isOnScreen && $0.windowLayer == 0 && $0.owningApplication?.processID != getpid()
                        && $0.frame.width > 40 && $0.frame.height > 40 && $0.frame.intersects(df)
                }.count
                base["cg_windows"] = ScreenLook.otherWindows(on: bounds)
                let filter = SCContentFilter(display: display, excludingApplications: hidden, exceptingWindows: [])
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

    private func fail(_ id: String, _ why: String, _ base: [String: Any]) {
        var m = base
        m["error"] = why
        daemon.send(m)
    }

    /// With `ax`, waits for the element walk (it ran while the screen was captured), stores the references, and adds
    /// `elements` and `snapshot`.
    private func send(_ shot: Shot, _ base: [String: Any], _ walk: Task<AXWalk, Never>?) {
        guard let walk else { return encodeAndSend(shot, base) }
        Task { @MainActor in
            let w = await walk.value
            var b = base
            let (snapshot, elements) = ElementStore.shared.replace(w)
            b["elements"] = elements
            b["snapshot"] = snapshot
            if let d = w.document { b["document"] = d }
            if let t = w.title, !t.isEmpty { b["window_title"] = t }
            if let f = w.frame { b["window_frame"] = ["x": f.minX.rounded(), "y": f.minY.rounded(), "w": f.width.rounded(), "h": f.height.rounded()] }
            if !w.trusted { b["ax_error"] = "denied" }
            log("ax snapshot elements=\(w.rows.count) ms=\(w.ms)\(w.empty.map { " empty=\($0)" } ?? "")")
            self.encodeAndSend(shot, b)
        }
    }

    /// Scales to at most 1280 px wide and encodes JPEG off the main thread, then sends.
    private func encodeAndSend(_ shot: Shot, _ base: [String: Any]) {
        let box = MessageDict(base)
        let daemon = self.daemon
        DispatchQueue.global(qos: .userInitiated).async {
            var m = box.value
            // The whole message must stay under the 1 MiB frame limit: the elements take their share.
            let extra = (m["elements"]).flatMap { try? JSONSerialization.data(withJSONObject: $0).count } ?? 0
            let maxBytes = min(700_000, (1_040_000 - extra - 3000) * 3 / 4)
            guard let (data, w, h) = ScreenLook.jpeg(shot.image, maxBytes: maxBytes) else {
                m["error"] = "encode_failed"; daemon.send(m); return
            }
            m["image_b64"] = data.base64EncodedString()
            m["media_type"] = "image/jpeg"
            m["width"] = w
            m["height"] = h
            daemon.send(m)
        }
    }

    nonisolated static func jpeg(_ src: CGImage, maxBytes: Int = 700_000) -> (Data, Int, Int)? {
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
            guard let kind = m["kind"] as? String, kind != "label",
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
