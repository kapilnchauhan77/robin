import AppKit
import ApplicationServices

// What robind gets to read of a screen, from a tree of plain values (`FakeScreen`).

extension Tests {
    static func readingTests() {
        aFormIsReadWithItsStates()
        whatLiesOnTopComesFirst()
        onlyWhatCanBeSeenIsListed()
        aLongWindowSaysThatItIsCut()
        aSlowAppCostsNoMoreThanItsTime()
        aControlKeepsItsIdAndNoneIsUsedTwice()
        theHashChangesWithWhatIsShown()
        aTaskGetsAPictureWhenItNeedsOne()
        oneLookTakesOnePictureAtATime()
        aTaskKnowsAnAppByEachOfItsNames()
        theListTellsWhetherItIsEnough()
        thePictureShowsTheFrontWindow()
        aCropIsSmallerThanThePictureOfTheDisplay()
    }

    private static let display = CGRect(x: 0, y: 0, width: 1440, height: 900)

    private static func walk(_ s: FakeScreen, _ reach: AXSnapshot.Reach = .task, menuOpen: Bool = false, clock: @escaping () -> CFAbsoluteTime = { 0 }) -> AXWalk {
        AXSnapshot.walk(display: display, pid: FakeScreen.app, reach: reach, ax: s, trusted: true, windows: { menuOpen ? [ScreenWindow(id: 9, pid: FakeScreen.app, layer: 101, frame: display)] : [] }, clock: clock)
    }

    /// A window that is the front one of the app.
    private static func window(_ s: FakeScreen, _ title: String = "Letters") -> AXUIElement {
        let w = s.add("AXWindow", title, CGRect(x: 0, y: 25, width: 1000, height: 800))
        s.link(s.app(FakeScreen.app), kAXFocusedWindowAttribute, w)
        return w
    }

    static func aFormIsReadWithItsStates() {
        let s = FakeScreen(), w = window(s)
        s.add("AXButton", "Send", in: w)
        for (name, n) in [("Reply", 0.0), ("Copy me", 1), ("Some", 2)] { s.add("AXCheckBox", name, in: w) { $0.number = n } }
        s.add("AXPopUpButton", "From", value: "Work", in: w)
        s.add("AXSlider", "Size", in: w) { $0.number = 12.504 }
        s.add("AXTextArea", "Body", value: String(repeating: "x", count: 412), in: w)
        s.add("AXTextField", "PIN", value: "1234", in: w) { $0.subrole = "AXSecureTextField" }
        // Deep in groups, as web pages are.
        var g = w
        for _ in 0..<30 { g = s.add("AXGroup", nil, CGRect(x: 0, y: 25, width: 900, height: 700), in: g) }
        s.add("AXLink", "Help", in: g)
        // No control by its role, but it has the keyboard.
        s.focus = s.add("AXGroup", "Note", in: g)
        let r = ElementStore.shared.replace(walk(s), task: "form")
        func row(_ label: String) -> [String: Any] { r.elements.first { $0["label"] as? String == label } ?? [:] }
        check(["Reply", "Copy me", "Some", "From", "Size"].map { row($0)["state"] as? String } == ["off", "on", "mixed", "Work", "12.5"], "switches, a pop-up and a slider say how they stand")
        check((row("Body")["value"] as? String)?.count == 200 && row("Body")["value_len"] as? Int == 412, "a long text with its whole length")
        check(row("PIN")["role"] as? String == "AXSecureTextField" && row("PIN")["secure"] as? Bool == true && row("PIN")["value"] == nil, "a password field without its text")
        check(row("Help")["role"] as? String == "AXLink", "a link 30 groups deep")
        check(row("Note")["focused"] as? Bool == true, "what has the keyboard is listed, whatever it is")
        check(!walk(s).cut, "and all of it is there")
    }

    static func whatLiesOnTopComesFirst() {
        let s = FakeScreen(), app = s.app(FakeScreen.app), w = window(s)
        s.add("AXButton", "Behind", in: w)
        let sheet = s.add("AXSheet", nil, CGRect(x: 200, y: 25, width: 400, height: 200), in: w)
        s.add("AXStaticText", value: "Delete this note?", CGRect(x: 220, y: 60, width: 200, height: 20), in: sheet)
        s.focus = s.add("AXButton", "Delete", CGRect(x: 220, y: 100, width: 80, height: 20), in: sheet)
        let bar = s.add("AXMenuBar", nil, CGRect(x: 0, y: 0, width: 1440, height: 25))
        s.link(app, kAXMenuBarAttribute, bar)
        let items = ["Apple", "Notes", "File"].map { s.add("AXMenuBarItem", $0, CGRect(x: 50, y: 0, width: 40, height: 25), in: bar) }
        let menu = s.add("AXMenu", nil, CGRect(x: 90, y: 25, width: 200, height: 300), in: items[2])
        s.add("AXMenuItem", "Print…", CGRect(x: 90, y: 60, width: 200, height: 20), in: menu)
        let ask = s.add("AXWindow", "Update", CGRect(x: 600, y: 300, width: 300, height: 200)) { $0.subrole = "AXDialog" }
        s.add("AXButton", "Later", CGRect(x: 620, y: 400, width: 80, height: 20), in: ask)
        s.lists[FakeScreen.app] = [kAXWindowsAttribute: [w, ask]]

        var r = walk(s).rows
        check(r.map(\.label) == ["Delete", "Delete this note?", "Behind", "Later", "Notes", "File"], "the dialog, the window, another dialog, the menu bar: \(r.map(\.label))")
        check(r.map(\.layer) == [.sheet, .sheet, .window, .dialog, .menubar, .menubar] && r[0].dialog == "Delete this note?" && r[2].dialog == nil, "each with what it belongs to, and its question")
        check(walk(s).menus == ["Notes", "File"], "the titles of the menus")
        s.change(items[2]) { $0.selected = true }
        r = walk(s, menuOpen: true).rows
        check(r.first?.label == "Print…" && r.first?.layer == .menu, "an open menu comes before all")
        check(walk(s, .window).rows.map(\.label) == ["Delete", "Delete this note?", "Behind"], "a glance reads the window only")
        s.focus = nil
        s.change(items[2]) { $0.selected = false }
        check(walk(s).rows.first?.label == "Delete", "a sheet that did not take the keyboard holds up its window all the same")
    }

    static func onlyWhatCanBeSeenIsListed() {
        let s = FakeScreen(), w = window(s)
        let area = s.add("AXScrollArea", nil, CGRect(x: 0, y: 100, width: 500, height: 200), in: w)
        s.add("AXButton", "Seen", CGRect(x: 10, y: 150, width: 50, height: 20), in: area)
        s.add("AXButton", "Scrolled away", CGRect(x: 10, y: 400, width: 50, height: 20), in: area)
        let table = s.add("AXTable", nil, CGRect(x: 500, y: 100, width: 400, height: 40_000), in: w)
        let rows = (0..<900).map { i in s.add("AXRow", "Row \(i)", CGRect(x: 500, y: 100 + 20 * Double(i), width: 400, height: 20), in: table) }
        s.lists[s.key(table)] = [kAXVisibleRowsAttribute: Array(rows[3...5])]
        let r = walk(s)
        check(r.rows.map(\.label) == ["Seen", "Row 3", "Row 4", "Row 5"] && !r.cut, "a list gives the rows on the screen: \(r.rows.map(\.label))")
    }

    static func aLongWindowSaysThatItIsCut() {
        let s = FakeScreen(), w = window(s)
        for i in 0..<250 { s.add("AXStaticText", value: "Line \(i)", in: w) }
        for i in 0..<250 { s.add("AXButton", "Button \(i)", in: w) }
        let last = s.add("AXSlider", "Volume", in: w)
        s.focus = last
        var r = walk(s)
        check(r.cut && r.rows.count == 300 && r.rows.filter { $0.role == "AXStaticText" }.count == 100, "300 rows, 100 of them text")
        check(r.rows.contains { $0.label == "Volume" && $0.focused }, "with the one that has the keyboard")
        for reach in [AXSnapshot.Reach.app, .window] {
            r = walk(s, reach)
            check(r.rows.count == 200 && r.cut && !r.rows.contains { $0.role == "AXStaticText" }, "\(reach): an older robind takes 200, and no text in place of a control")
        }
        let few = FakeScreen(), v = window(few)
        for i in 0..<250 { few.add("AXButton", "Button \(i)", in: v) }
        few.add("AXStaticText", value: "Line", in: v)
        check(walk(few).rows.count == 251 && !walk(few).cut, "what text does not need goes to the controls")
        var g = v
        for _ in 0..<60 { g = few.add("AXGroup", nil, CGRect(x: 0, y: 25, width: 900, height: 700), in: g) }
        check(walk(few).cut, "a part too deep to read is said too")
    }

    /// Every question to the app takes 5 ms.
    static func aSlowAppCostsNoMoreThanItsTime() {
        func slow(_ reach: AXSnapshot.Reach, menuOpen: Bool = false, _ build: (FakeScreen, _ window: AXUIElement) -> Void) -> AXWalk {
            let s = FakeScreen(), w = window(s)
            for i in 0..<100 { s.add("AXButton", "Button \(i)", in: w) }
            build(s, w)
            var t = 0.0
            s.onAsk = { t += 0.005 }
            return walk(s, reach, menuOpen: menuOpen) { t }
        }
        func menus(_ s: FakeScreen) {
            let bar = s.add("AXMenuBar")
            s.link(s.app(FakeScreen.app), kAXMenuBarAttribute, bar)
            for i in 0..<31 { s.add("AXMenuBarItem", "Menu \(i)", in: bar) }
        }
        for reach in [AXSnapshot.Reach.app, .task] {
            let cases: [(String, AXWalk)] = [
                ("a long window", slow(reach) { _, _ in }),
                ("a long menu bar", slow(reach) { s, _ in menus(s) }),
                ("the keyboard deep in groups", slow(reach) { s, w in
                    var g = w
                    for _ in 0..<38 { g = s.add("AXGroup", nil, CGRect(x: 0, y: 25, width: 900, height: 700), in: g) }
                    s.focus = s.add("AXTextArea", "Body", in: g)
                }),
                ("a window of many parts", slow(reach) { s, w in s.nodes[s.key(w)]!.children = s.nodes[s.key(w)]!.children.flatMap { [$0, s.add("AXGroup")] } }),
            ]
            for (name, r) in cases {
                check(r.cut && r.ms <= 155 && r.rows.contains { $0.label == "Button 0" }, "\(reach), \(name): \(r.rows.count) rows in \(r.ms) ms, and it says that some are missing")
            }
            let open = slow(reach, menuOpen: true) { s, _ in menus(s); s.lists[FakeScreen.app] = [kAXWindowsAttribute: (0..<40).map { s.add("AXWindow", "Window \($0)") }] }
            check(open.cut && open.ms <= 155, "\(reach), an open menu and many windows: \(open.ms) ms")
        }
    }

    static func aControlKeepsItsIdAndNoneIsUsedTwice() {
        let s = FakeScreen(), w = window(s), store = ElementStore()
        func look(_ task: String? = "h1") -> [String: String] {
            Dictionary(uniqueKeysWithValues: store.replace(walk(s), task: task).elements.map { ($0["label"] as! String, $0["id"] as! String) })
        }
        let a = s.add("AXButton", "Archive", CGRect(x: 10, y: 100, width: 60, height: 20), in: w)
        s.add("AXButton", "Send", CGRect(x: 100, y: 100, width: 60, height: 20), in: w)
        let first = look()
        check(first == ["Archive": "e1", "Send": "e2"], "the first look")
        // A new control in front, the same objects behind it, one with a new name and place.
        s.nodes[s.key(w)]!.children.insert(s.add("AXButton", "New", CGRect(x: 300, y: 100, width: 60, height: 20)), at: 0)
        s.change(a) { $0.title = "Archived"; $0.frame = CGRect(x: 10, y: 300, width: 60, height: 20) }
        check(look() == ["New": "e3", "Archived": "e1", "Send": "e2"], "the same controls keep their ids")
        // The app builds its window anew.
        s.nodes[s.key(w)]!.children = []
        s.add("AXButton", "Send", CGRect(x: 104, y: 100, width: 60, height: 20), in: w)
        s.add("AXButton", "New", CGRect(x: 700, y: 500, width: 60, height: 20), in: w)
        check(look() == ["Send": "e2", "New": "e4"], "the same name at the same place is the same control, and one elsewhere is not")
        check(store.entry("e1", task: "h1") == nil, "an id that is gone names nothing")
        s.add("AXButton", "Archive", CGRect(x: 10, y: 100, width: 60, height: 20), in: w)
        check(look()["Archive"] == "e5", "and is not given again")
        let plain = look(nil)
        check(Set(plain.values) == ["e1", "e2", "e3"] && look(nil) == plain, "a look without a task counts from 1, as before")
        check(CFEqual(store.entry("e5", task: "h1")!.el, s.nodes[s.key(w)]!.children[2]), "and does not touch the ids of the task")
        // An app that names one control twice.
        s.nodes[s.key(w)]!.children.append(s.nodes[s.key(w)]!.children[2])
        for n in 1...2 {
            let ids = store.replace(walk(s), task: "h1").elements.compactMap { $0["id"] as? String }
            check(ids.count == 4 && Set(ids).count == 4, "look \(n): no two entries have the same id")
        }
    }

    static func theHashChangesWithWhatIsShown() {
        let s = FakeScreen(), w = window(s)
        let field = s.add("AXTextField", "To", value: "Dana", in: w), send = s.add("AXButton", "Send", in: w)
        let before = walk(s).hash(), without = walk(s).hash(except: field)
        s.change(w) { $0.frame = CGRect(x: 5, y: 30, width: 1000, height: 800) }
        s.change(send) { $0.frame?.origin.x += 40 }
        check(walk(s).hash() == before && before.allSatisfy(\.isHexDigit), "a window that moved is the same one")
        s.focus = field
        s.change(field) { $0.value = "Dana, Kim" }
        check(walk(s).hash() != before && walk(s).hash(except: field) == without, "the text of a field counts, unless Robin wrote it")
        s.change(send) { $0.enabled = false }
        check(walk(s).hash(except: field) != without, "a button that went grey counts always")
    }

    /// Plain buttons that fill the window, all of them named.
    private static func full(_ n: Int = 20) -> AXWalk {
        var w = AXWalk()
        w.frame = CGRect(x: 0, y: 0, width: 1000, height: 800)
        w.rows = (0..<n).map { i in
            ListedElement(el: AXUIElementCreateApplication(pid_t(600_000 + i)), role: "AXButton", label: "Button \(i)", frame: CGRect(x: 0, y: 800 * Double(i) / Double(n), width: 1000, height: 800 / Double(n) - 2))
        }
        return w
    }

    /// Messages that come from any thread.
    private final class Answers: @unchecked Sendable {
        private let lock = NSLock()
        private var all: [[String: Any]] = []
        var ids: [String] { lock.withLock { all.compactMap { $0["id"] as? String } } }
        var first: [String: Any]? { lock.withLock { all.first } }
        func add(_ m: [String: Any]) { let m = MessageDict(m); lock.withLock { all.append(m.value) } }
        func clear() { lock.withLock { all = [] } }
    }

    static func aTaskGetsAPictureWhenItNeedsOne() {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("robin-look-\(getpid()).png")
        defer { try? FileManager.default.removeItem(at: file) }
        let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 2000, pixelsHigh: 1000, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                   colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        try! rep.representation(using: .png, properties: [:])!.write(to: file)
        let l = ScreenLook(daemon: Daemon(), fixedImage: file.path)
        let got = Answers()
        var shown = full()
        l.answer = { got.add($0) }
        l.frontPid = { FakeScreen.app }
        l.windows = { [ScreenWindow(id: 41, pid: FakeScreen.app, frame: CGRect(x: 0, y: 0, width: 1000, height: 800))] }
        l.walk = { _, _ in shown }
        func look(_ fields: [String: Any]) -> [String: Any] {
            got.clear()
            var m = fields
            m["task"] = "p1"
            l.capture(id: "p1.c1", ax: true, look: TaskLook(sent(m)))
            check(within { got.first != nil }, "an answer to a look")
            return got.first ?? [:]
        }
        var m = look(["picture": "auto", "width": 1024])
        check(m["image_b64"] == nil && m["error"] == nil && (m["elements"] as? [Any])?.count == 20, "a list that tells enough comes alone")
        check(m["task"] as? String == "p1" && m["window"] as? Int == 41 && m["pid"] as? Int == 4242 && m["hash"] as? String == shown.hash() && m["settled"] is NSNull, "with what the task needs to go on")
        let hash = shown.hash()
        shown.cut = true
        m = look(["picture": "auto", "width": 1024])
        check(m["image_b64"] != nil && m["width"] as? Int == 1024 && m["height"] as? Int == 512 && m["cut"] as? Bool == true, "a list with holes comes with a picture as wide as asked")
        check(look(["picture": "no"])["image_b64"] == nil && look([:])["image_b64"] != nil, "`no` and `yes` count whatever the list says")
        shown.rows[0].label = "Pause"
        m = look(["picture": "no", "settle": ["base": hash, "stable": false, "own": NSNull(), "max_ms": 900]])
        check(m["settled"] as? String == "changed" && (m["waited_ms"] as? Double ?? 900) < 500, "a screen that changed is answered at once")
        m = look(["picture": "no", "settle": ["base": shown.hash(), "stable": false, "own": NSNull(), "max_ms": 200]])
        check(m["settled"] as? String == "unchanged" && (m["waited_ms"] as? Double ?? 0) >= 200, "one that did not, at the limit")
    }

    /// The pictures that a look had taken, by number.
    @MainActor
    private final class Pictures { var started = 0, live = 0, finished = 0 }

    static func oneLookTakesOnePictureAtATime() {
        let l = ScreenLook(daemon: Daemon(), fixedImage: nil), got = Answers(), seen = Pictures(), shot = Pictures()
        let image = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 8, pixelsHigh: 8, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                     colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!.cgImage!
        l.answer = { got.add($0) }
        l.frontPid = { FakeScreen.app }
        l.windows = { [] }
        /// Whether the picture was under way while the elements were read, for each read.
        var together: [Bool] = []
        /// How many reads see another screen than the one before.
        var moving = 0
        l.walk = { _, _ in
            seen.started += 1
            try? await Task.sleep(nanoseconds: 20_000_000)
            together.append(shot.live > 0)
            var w = full()
            w.rows[0].label = "Part \(min(seen.started, moving))"
            return w
        }
        l.picture = { _, _, _, _ in
            shot.started += 1
            shot.live += 1
            defer { shot.live -= 1 }
            let n = shot.started
            try await Task.sleep(nanoseconds: 150_000_000)
            shot.finished += 1
            return ScreenLook.Taken(shot: Shot(image: image), fields: ["number": n])
        }
        func look(_ id: String, _ fields: [String: Any]) {
            (seen.started, shot.started, shot.finished, together) = (0, 0, 0, [])
            l.capture(id: id, ax: true, look: TaskLook(sent(fields.merging(["task": "p1"]) { $1 })))
        }
        let opening: [String: Any] = ["base": "0", "stable": true, "own": NSNull(), "max_ms": 5000]
        moving = 4
        look("p1.c1", ["picture": "yes", "settle": opening])
        check(within { got.first != nil }, "an answer")
        check(got.first?["number"] as? Int == shot.started && shot.started > 1, "the picture belongs to the elements that are sent: \(got.first?["number"] ?? 0) of \(shot.started)")
        check(within { shot.live == 0 } && shot.finished == 1, "one that is out of date is not taken to its end: \(shot.finished)")
        got.clear()
        look("p1.c2", ["picture": "yes", "settle": ["base": "0", "stable": false, "own": NSNull(), "max_ms": 900]])
        check(within { got.first != nil } && together == [true], "a change that is there at once has its picture under way: \(together)")
        got.clear()
        look("p1.c3", ["picture": "no", "settle": opening])
        check(within { got.first != nil } && shot.started == 0, "and `no` takes none")

        // robind stops in the middle of a look. The next one uses the same ids.
        got.clear()
        look("p2.c1", ["picture": "yes"])
        check(within { shot.live == 1 }, "a look")
        l.daemonGone()
        look("p2.c2", ["picture": "yes"])
        check(within { got.first != nil } && got.ids == ["p2.c2"], "only the look of the new robind is answered: \(got.ids)")
    }

    /// The user can write any name of an app under `## Ignore apps`, and robind judges a look of a task by all of them.
    static func aTaskKnowsAnAppByEachOfItsNames() {
        let l = ScreenLook(daemon: Daemon(), fixedImage: nil), got = Answers(), room = CGRect(x: 0, y: 0, width: 800, height: 600)
        l.answer = { got.add($0) }
        l.frontPid = { 7 }
        l.names = { $0 == 7 ? AppNames(name: "zqterm2", file: "zqterm") : AppNames(name: "zqnotes") }
        l.windows = { [ScreenWindow(id: 1, pid: 7, frame: room), ScreenWindow(id: 2, pid: 8, frame: room)] }
        l.walk = { _, _ in full() }
        func look(_ exclude: [String]) -> [String: Any] {
            got.clear()
            l.capture(id: "p1.c1", ax: true, exclude: exclude, look: TaskLook(sent(["task": "p1", "picture": "no"])))
            check(within { got.first != nil }, "an answer to a look")
            return got.first ?? [:]
        }
        let all = look([])
        check(all["front_app"] as? String == "zqterm2" && all["names"] as? [String] == ["zqterm2", "zqterm"], "the app in front, with every name: \(all["names"] ?? "none")")
        check(all["running"] as? [String] == ["zqnotes", "zqterm2"], "the apps with a window")
        check(look(["ZQterm"])["running"] as? [String] == ["zqnotes"], "one that is ignored by the name of its file stays out")
    }

    static func theListTellsWhetherItIsEnough() {
        check(!ScreenLook.needsPicture(full()), "twenty named buttons all over the window")
        var w = full(12)
        w.rows[3].enabled = false
        check(ScreenLook.needsPicture(w), "fewer than 12 that can be used")
        w = full(12)
        w.rows[0].layer = .menubar
        check(ScreenLook.needsPicture(w), "the menu bar does not count")
        w = full(21)
        for i in 0..<7 { w.rows[i].label = "" }
        check(!ScreenLook.needsPicture(w), "a third without a name is still enough")
        w.rows[7].label = ""
        check(ScreenLook.needsPicture(w), "more is not")
        w = full()
        for i in w.rows.indices { w.rows[i].frame.size.width = 700 }
        check(ScreenLook.needsPicture(w), "a part of 30 % where nothing is listed")
        for i in w.rows.indices { w.rows[i].frame.size.width = 780 }
        check(!ScreenLook.needsPicture(w), "one of 20 % is a margin")
    }

    static func thePictureShowsTheFrontWindow() {
        let front = ScreenWindow(id: 2, pid: 5, frame: CGRect(x: 100, y: 100, width: 600, height: 400))
        let behind = ScreenWindow(id: 3, pid: 5, frame: CGRect(x: 0, y: 0, width: 1400, height: 880)), other = ScreenWindow(id: 4, pid: 6, frame: CGRect(x: 900, y: 50, width: 300, height: 300))
        func crop(_ all: [ScreenWindow]) -> CGRect? { ScreenLook.crop(all, pid: 5, display: display) }
        check(crop([other, front, behind]) == front.frame, "the front window alone")
        let menu = ScreenWindow(id: 9, pid: 5, layer: 101, frame: CGRect(x: 650, y: 300, width: 200, height: 300)), icon = ScreenWindow(id: 8, pid: 5, layer: 25, frame: CGRect(x: 1300, y: 0, width: 30, height: 25))
        check(crop([icon, menu, front, behind]) == CGRect(x: 100, y: 100, width: 750, height: 500), "with its open menu, not with its icon in the menu bar")
        check(crop([behind, front]) == nil, "a window as large as the display")
        check(crop([ScreenWindow(id: 1, pid: 7, owner: "SecurityAgent", layer: 1000, frame: other.frame), front]) == nil, "or a question of macOS: the whole display")
        check(crop([other]) == nil, "and so for an app without a window")
        let a = ScreenLook.size(front.frame, scale: 2, width: 1280), b = ScreenLook.size(front.frame, scale: 2, width: 1024)
        check(a.w == 1200 && a.h == 800 && b.w == 1024 && b.h == 683, "as wide as asked, and never wider than it is")
    }

    // MARK: picture size
    /// A picture of this part of the display (nil: all of it) as capture sizes it, then encoded as it is sent, decoded again for its pixels.
    private static func sent(_ part: CGRect, _ shown: CGRect, scale: CGFloat = 2, width: Int = 1280) -> (w: Int, h: Int)? {
        let s = ScreenLook.captureSize(crop: part == shown ? nil : part, display: shown, scale: scale, width: width)
        guard let ctx = CGContext(data: nil, width: s.w, height: s.h, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return nil }
        ctx.setFillColor(CGColor(red: 0.2, green: 0.5, blue: 0.8, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: s.w, height: s.h))
        guard let image = ctx.makeImage(), let (data, w, h) = ScreenLook.jpeg(image, maxWidth: width), let back = NSBitmapImageRep(data: data) else { return nil }
        return back.pixelsWide == w && back.pixelsHigh == h ? (w, h) : nil
    }

    static func aCropIsSmallerThanThePictureOfTheDisplay() {
        let shown = CGRect(x: 0, y: 0, width: 1512, height: 982)
        let front = ScreenWindow(id: 2, pid: 5, frame: CGRect(x: 100, y: 100, width: 1100, height: 760))
        let full = sent(shown, shown), part = ScreenLook.crop([front], pid: 5, display: shown).flatMap { sent($0, shown) }
        check(full?.w == 1280 && full?.h == 831, "the whole display: \(full.map { "\($0.w)x\($0.h)" } ?? "none")")
        check(part?.w == 928 && part?.h == 641, "a window of 1100x760 points, as wide as the display would show it, in blocks of 8: \(part.map { "\($0.w)x\($0.h)" } ?? "none")")
        if let full, let part { check(1 - Double(part.w * part.h) / Double(full.w * full.h) >= 0.44, "at least 44 % fewer pixels than the display") }
        let menu = ScreenWindow(id: 9, pid: 5, layer: 101, frame: CGRect(x: 900, y: 300, width: 400, height: 500))
        let withMenu = ScreenLook.crop([menu, front], pid: 5, display: shown)
        check(withMenu == CGRect(x: 100, y: 100, width: 1200, height: 760), "the window with its open menu")
        let open = withMenu.flatMap { sent($0, shown) }
        check(open?.w == 1008 && open?.h == 638, "which is no larger than the same part of the display: \(open.map { "\($0.w)x\($0.h)" } ?? "none")")
        let narrow = sent(front.frame, shown, width: 1024), narrowFull = sent(shown, shown, width: 1024)
        check(narrow?.w == 744 && narrow?.h == 514 && narrowFull?.w == 1024 && narrowFull?.h == 665, "a narrower setting scales both: \(narrow.map { "\($0.w)x\($0.h)" } ?? "none")")
        let wide = sent(front.frame, shown, width: 4000), wideFull = sent(shown, shown, width: 4000)
        check(wide?.w == 2200 && wide?.h == 1520 && wideFull?.w == 3024 && wideFull?.h == 1964, "a wider one never adds pixels: \(wide.map { "\($0.w)x\($0.h)" } ?? "none")")
        check(sent(shown, shown, width: 1000)?.w == 1000, "the whole display is as wide as asked, not rounded to blocks")
        let tiny = sent(CGRect(x: 10, y: 10, width: 5, height: 3), shown), strip = sent(CGRect(x: 0, y: 0, width: 1512, height: 20), shown)
        let speck = sent(CGRect(x: 10, y: 10, width: 0.4, height: 0.4), shown)
        check(speck?.w == 1 && speck?.h == 1, "never an empty picture")
        check(tiny?.w == 4 && tiny?.h == 3 && strip?.w == 1280 && strip?.h == 17, "a small part keeps both sides: \(tiny.map { "\($0.w)x\($0.h)" } ?? "none")")
    }
    // MARK: end picture size
}
