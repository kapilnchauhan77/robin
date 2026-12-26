import AppKit
import ApplicationServices

/// Reads the screen once an action has shown its effect, not at once and not after a fixed wait. The clock and all that
/// is read come from outside, so that a test can play a page that fills in slowly.
@MainActor
struct Settle {
    /// What a few accessibility calls tell of the front app. The text itself is not kept.
    struct Signs: Equatable, Sendable {
        var pid: pid_t?
        var window: AXKey?
        var title: String?
        var focus: AXKey?
        /// How long the text in the field with the keyboard is.
        var length = 0

        /// `own`: the field Robin typed into, whose text is no sign.
        nonisolated static func read(_ ax: any AXAccess, _ pid: pid_t?, own: AXKey?) -> Signs {
            guard let pid else { return Signs() }
            let app = ax.app(pid), window = ax.element(app, kAXFocusedWindowAttribute), focus = ax.element(app, kAXFocusedUIElementAttribute).map(AXKey.init)
            return Signs(pid: pid, window: window.map(AXKey.init), title: window.flatMap { ax.string($0, kAXTitleAttribute) }, focus: focus,
                         length: focus == nil || focus == own ? 0 : ax.string(focus!.el, kAXValueAttribute)?.utf16.count ?? 0)
        }
    }

    let ask: TaskLook.Settle
    /// The task's look before the action, and the field that Robin typed into.
    let before: AXWalk?
    let own: AXUIElement?
    /// Milliseconds.
    var now: () -> Double = nowMs
    var sleep: (Double) async -> Void = { try? await Task.sleep(nanoseconds: UInt64(max(0, $0) * 1_000_000)) }
    let signs: () async -> Signs
    /// The app told of a change since the last call.
    let noticed: () -> Bool
    /// `likely`: this read can be the one that is reported, so its picture is taken with it.
    let walk: (_ likely: Bool) async -> AXWalk

    /// An app that tells nothing and shows nothing in the signs is read in full at these times.
    private static let readAnyway = [150.0, 400, 800]
    /// Milliseconds between two looks at the signs.
    private static let probeEvery = 40.0

    func run() async -> (walk: AXWalk, settled: TaskScreen.Settled, waited: Double) {
        let start = now()
        var waited: Double { now() - start }
        var last = await signs()
        _ = noticed()
        // The change can be there already.
        var w = await walk(!ask.stable && ask.base != nil)
        let same = unchanged(since: w)
        var full = Settle.readAnyway[...]
        // The probe runs every 40 ms from the last probe. A slow walk has used that time already, so the next probe follows it at once.
        var due = start + Settle.probeEvery
        while same(w) {
            guard waited < ask.maxMs else { return (w, .unchanged, waited) }
            let wait = min(due - now(), ask.maxMs - waited)
            if wait > 0 { await sleep(wait) }
            due = now() + Settle.probeEvery
            let s = await signs()
            var look = s != last || waited >= ask.maxMs
            last = s
            if noticed() { look = true }
            while let t = full.first, waited >= t { full.removeFirst(); look = true }
            // With `stable` a change is read again before it is reported.
            if look { w = await walk(!ask.stable) }
        }
        guard ask.stable else { return (w, .changed, waited) }
        while waited < ask.maxMs {
            await sleep(min(100, ask.maxMs - waited))
            let next = await walk(true)
            // An app that has no window yet is still opening.
            if next.empty == nil, next.hash() == w.hash() { return (next, .changed, waited) }
            w = next
        }
        return (w, .cap, waited)
    }

    /// Whether a look shows what was there before the action.
    private func unchanged(since first: AXWalk) -> (AXWalk) -> Bool {
        if let own, let before, before.hash() == ask.base {
            let h = before.hash(except: own)
            return { $0.hash(except: own) == h }
        }
        let h = ask.base ?? first.hash()
        return { $0.hash() == h }
    }
}

/// Hears from the front app that something in it changed. Only while an action settles.
@MainActor
final class ChangeListener {
    private var observer: AXObserver?
    private var pid: pid_t?
    private var heard = false
    private static let kinds = [
        kAXWindowCreatedNotification, kAXUIElementDestroyedNotification, kAXFocusedWindowChangedNotification, kAXFocusedUIElementChangedNotification,
        kAXTitleChangedNotification, kAXValueChangedNotification, kAXLayoutChangedNotification, kAXMenuOpenedNotification, kAXMenuClosedNotification,
        kAXSheetCreatedNotification, kAXSelectedRowsChangedNotification,
    ]

    /// True once after each change. `pid`: the app in front now, which can be another one than before.
    func changed(_ pid: pid_t?) -> Bool {
        if pid != self.pid { listen(to: pid) }
        defer { heard = false }
        return heard
    }

    private func listen(to pid: pid_t?) {
        stop()
        self.pid = pid
        guard let pid, pid != getpid(), AXIsProcessTrusted() else { return }
        var made: AXObserver?
        let hear: AXObserverCallback = { _, _, _, me in
            guard let me else { return }
            let l = Unmanaged<ChangeListener>.fromOpaque(me).takeUnretainedValue()
            MainActor.assumeIsolated { l.heard = true }
        }
        guard AXObserverCreate(pid, hear, &made) == .success, let o = made else { return }
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.03)
        for k in Self.kinds {
            // An app that is busy now shows its change in the signs, or in a full read.
            if AXObserverAddNotification(o, app, k as CFString, Unmanaged.passUnretained(self).toOpaque()) == .cannotComplete { break }
        }
        CFRunLoopAddSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(o), .commonModes)
        observer = o
    }

    func stop() {
        if let observer { CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(observer), .commonModes) }
        observer = nil
        pid = nil
    }
}
