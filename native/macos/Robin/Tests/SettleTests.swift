import AppKit
import ApplicationServices

// When a look after an action is answered, with walks that take as long as recorded ones and a clock that the test moves.

extension Tests {
    static func settleTests() {
        aPageThatFillsInIsReportedOnce()
        nothingNewIsSaidAsSuch()
        aSilentAppIsReadAnyway()
        whatRobinTypedIsNoChange()
        whatNeverStopsMovingEndsAtTheLimit()
        theSignsOfTheFrontApp()
        aSlowWalkDoesNotDelayTheNextProbe()
    }

    /// A screen that shows `stages[i]` from its time on.
    @MainActor
    final class SlowScreen {
        var clock = 0.0
        var stages: [(from: Double, texts: [String])]
        /// What a walk of this app costs, in turn: from a mail app's window.
        var costs = [31.0, 28, 44, 36]
        /// Times at which the app tells of a change.
        var told: [Double] = []
        /// The signs show the stage.
        var signs = true
        private(set) var walks: [Double] = []
        /// Every wait that was asked for.
        private(set) var sleeps: [Double] = []
        private var askedAt = -1.0
        let field = AXUIElementCreateApplication(700_000)

        init(_ stages: [(Double, [String])]) { self.stages = stages.map { (from: $0.0, texts: $0.1) } }

        var stage: Int { stages.lastIndex { $0.from <= clock } ?? 0 }

        func look() -> AXWalk {
            var w = AXWalk()
            w.empty = stages[stage].texts.isEmpty ? "no_window" : nil
            w.rows = stages[stage].texts.enumerated().map { i, t in
                t.hasPrefix("own:") ? ListedElement(el: field, role: "AXTextField", label: "To", value: String(t.dropFirst(4)))
                    : ListedElement(el: AXUIElementCreateApplication(pid_t(700_001 + i)), role: "AXButton", label: t)
            }
            return w
        }

        func settle(_ ask: TaskLook.Settle, before: AXWalk? = nil, own: Bool = false) -> (walk: AXWalk, settled: TaskScreen.Settled, waited: Double) {
            walks = []
            sleeps = []
            var lastProbe = -Double.infinity
            var out: (walk: AXWalk, settled: TaskScreen.Settled, waited: Double)?
            let s = Settle(ask: ask, before: before, own: own ? field : nil, now: { self.clock }, sleep: { self.sleeps.append($0); self.clock += $0; await Task.yield() },
                           signs: {
                               // A stalled probe would otherwise spin on the main actor and block the test timeout.
                               if self.clock <= lastProbe {
                                   Tests.check(false, "screen probes must advance the clock")
                                   self.clock = lastProbe + ask.maxMs
                               }
                               lastProbe = self.clock
                               return Settle.Signs(pid: 1, length: self.signs ? self.stage : 0)
                           },
                           noticed: { defer { self.askedAt = self.clock }; return self.told.contains { $0 > self.askedAt && $0 <= self.clock } },
                           walk: { _ in
                               let w = self.look()
                               self.walks.append(self.clock)
                               self.clock += self.costs[(self.walks.count - 1) % self.costs.count]
                               await Task.yield()
                               return w
                           })
            Task { @MainActor in out = await s.run() }
            Tests.check(Tests.within { out != nil }, "the look ends")
            return out ?? (AXWalk(), .cap, 0)
        }
    }

    static func aPageThatFillsInIsReportedOnce() {
        let s = SlowScreen([(0, ["Search"]), (120, ["Search", "Loading"]), (230, ["Search", "Loading", "Result 1"]), (350, ["Result 1", "Result 2"])])
        let base = s.look().hash()
        var r = s.settle(.init(base: base, stable: true, maxMs: 1500))
        check(r.settled == .changed && r.walk.rows.map(\.label) == ["Result 1", "Result 2"], "after the last stage: \(r.walk.rows.map(\.label))")
        check(r.waited > 350 && r.waited < 700, "and soon after it: \(r.waited) ms")
        s.clock = 0
        r = s.settle(.init(base: base, maxMs: 1000))
        check(r.settled == .changed && r.walk.rows.map(\.label) == ["Search", "Loading"] && r.waited < 230, "without `stable` the first change is enough")
        s.clock = 500
        r = s.settle(.init(base: base, maxMs: 1000))
        check(r.settled == .changed && s.walks.count == 1 && r.waited < 50, "a change that is there already is not waited for")
        let app = SlowScreen([(0, ["Dock"]), (90, []), (420, ["Inbox"])])
        r = app.settle(.init(base: app.look().hash(), stable: true, maxMs: 1500))
        check(r.settled == .changed && r.walk.rows.map(\.label) == ["Inbox"], "an app without a window yet is still opening")
    }

    static func nothingNewIsSaidAsSuch() {
        let s = SlowScreen([(0, ["Search"])])
        s.told = [100]
        for ask in [TaskLook.Settle(base: s.look().hash(), maxMs: 1000), .init(base: nil, stable: true, maxMs: 1000)] {
            s.clock = 0
            let r = s.settle(ask)
            check(r.settled == .unchanged && r.waited >= 1000 && r.waited < 1100 && !r.walk.rows.isEmpty, "the wait ends at its limit with what is there: \(r.waited) ms")
            check(s.walks.count == 6, "read at the start, when the app told of something, three times anyway, and at the end: \(s.walks)")
        }
    }

    static func aSilentAppIsReadAnyway() {
        let s = SlowScreen([(0, ["Play"]), (300, ["Pause"])])
        s.signs = false
        var r = s.settle(.init(base: s.look().hash(), maxMs: 1000))
        check(r.settled == .changed && r.waited >= 400 && r.waited < 480, "at the next of the fixed times: \(r.waited) ms")
        s.clock = 0
        s.told = [310]
        r = s.settle(.init(base: SlowScreen([(0, ["Play"])]).look().hash(), maxMs: 1000))
        check(r.waited < 400, "sooner when the app tells: \(r.waited) ms")
    }

    static func whatRobinTypedIsNoChange() {
        let s = SlowScreen([(0, ["own:", "Send"]), (100, ["own:Dana", "Send"]), (300, ["own:Dana", "Send", "Dana Smith"])])
        s.told = [100, 300]
        let before = s.look()
        let r = s.settle(.init(base: before.hash(), own: "e1", maxMs: 1000), before: before, own: true)
        check(r.settled == .changed && r.walk.rows.last?.label == "Dana Smith", "the list under the field is the change, not the text in it")
        s.clock = 0
        check(s.settle(.init(base: before.hash(), maxMs: 1000)).walk.rows.count == 2, "without `own` the text is one")
    }

    static func whatNeverStopsMovingEndsAtTheLimit() {
        let s = SlowScreen((0..<200).map { (Double($0) * 50, ["Frame \($0)"]) })
        let r = s.settle(.init(base: s.look().hash(), stable: true, maxMs: 1500))
        check(r.settled == .cap && r.waited >= 1500 && r.waited < 1600, "it is answered with what is there: \(r.waited) ms")
    }

    /// C6: the screen changes once, a walk takes 24 or 110 ms. From the change to the answer: at most 40 ms and one walk.
    static func aSlowWalkDoesNotDelayTheNextProbe() {
        for change in [80.0, 300, 900] {
            for walk in [24.0, 110] {
                let s = SlowScreen([(0, ["Search"]), (change, ["Search", "Result"])])
                s.costs = [walk]
                let r = s.settle(.init(base: s.look().hash(), maxMs: 1000))
                let delay = r.waited - change
                check(r.settled == .changed && r.walk.rows.map(\.label) == ["Search", "Result"], "the change is the answer at \(change)/\(walk): \(r.walk.rows.map(\.label))")
                check(delay <= 40 + walk, "answered \(delay) ms after the change at \(change) ms with a walk of \(walk) ms, walks at \(s.walks)")
                check(s.sleeps.allSatisfy { $0 > 0 && $0 <= 40 }, "the probe waits for its turn and does not spin: \(s.sleeps.filter { $0 <= 0 || $0 > 40 })")
            }
        }
    }

    static func theSignsOfTheFrontApp() {
        let s = FakeScreen(), app = s.app(FakeScreen.app), a = s.add("AXWindow", "One"), b = s.add("AXWindow", "One"), field = s.add("AXTextField", "To", value: "Da")
        func signs(own: AXKey? = nil) -> Settle.Signs { Settle.Signs.read(s, FakeScreen.app, own: own) }
        s.link(app, kAXFocusedWindowAttribute, a)
        s.focus = field
        var last = signs()
        func changed(_ what: String, _ f: () -> Void) { f(); check(signs() != last, what); last = signs() }
        check(signs() == last, "the same twice when nothing happens")
        changed("another window") { s.link(app, kAXFocusedWindowAttribute, b) }
        changed("another title") { s.change(b) { $0.title = "Two" } }
        changed("a longer text") { s.change(field) { $0.value = "Dana" } }
        let own = signs(own: AXKey(field))
        s.change(field) { $0.value = "Dana, Kim" }
        check(signs(own: AXKey(field)) == own, "but not of the field Robin types into")
        changed("the keyboard elsewhere") { s.focus = a }
    }
}
