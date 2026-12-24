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
    }

    private static let display = CGRect(x: 0, y: 0, width: 1440, height: 900)

    private static func walk(_ s: FakeScreen, _ reach: AXSnapshot.Reach = .task, clock: @escaping () -> CFAbsoluteTime = { 0 }) -> AXWalk {
        AXSnapshot.walk(display: display, pid: FakeScreen.app, reach: reach, ax: s, trusted: true, clock: clock)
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
        s.add("AXStaticText", value: "Delete this note?", in: sheet)
        s.focus = s.add("AXButton", "Delete", in: sheet)
        let bar = s.add("AXMenuBar", nil, CGRect(x: 0, y: 0, width: 1440, height: 25))
        s.link(app, kAXMenuBarAttribute, bar)
        let items = ["Apple", "Notes", "File"].map { s.add("AXMenuBarItem", $0, CGRect(x: 50, y: 0, width: 40, height: 25), in: bar) }
        let menu = s.add("AXMenu", nil, CGRect(x: 90, y: 25, width: 200, height: 300), in: items[2])
        s.add("AXMenuItem", "Print…", in: menu)
        let ask = s.add("AXWindow", "Update", CGRect(x: 600, y: 300, width: 300, height: 200)) { $0.subrole = "AXDialog" }
        s.add("AXButton", "Later", in: ask)
        s.lists[FakeScreen.app] = [kAXWindowsAttribute: [w, ask]]

        var r = walk(s).rows
        check(r.map(\.label) == ["Delete", "Delete this note?", "Behind", "Later", "Notes", "File"], "the dialog, the window, another dialog, the menu bar: \(r.map(\.label))")
        check(r.map(\.layer) == [.sheet, .sheet, .window, .dialog, .menubar, .menubar] && r[0].dialog == "Delete this note?" && r[2].dialog == nil, "each with what it belongs to, and its question")
        check(walk(s).menus == ["Notes", "File"], "the titles of the menus")
        s.change(items[2]) { $0.selected = true }
        r = walk(s).rows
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
        r = walk(s, .app)
        check(r.rows.count == 200 && r.cut, "an older robind takes 200")
        let few = FakeScreen(), v = window(few)
        for i in 0..<250 { few.add("AXButton", "Button \(i)", in: v) }
        few.add("AXStaticText", value: "Line", in: v)
        check(walk(few).rows.count == 251 && !walk(few).cut, "what text does not need goes to the controls")
        var g = v
        for _ in 0..<60 { g = few.add("AXGroup", nil, CGRect(x: 0, y: 25, width: 900, height: 700), in: g) }
        check(walk(few).cut, "a part too deep to read is said too")
    }

    static func aSlowAppCostsNoMoreThanItsTime() {
        let s = FakeScreen(), w = window(s)
        for i in 0..<100 { s.add("AXButton", "Button \(i)", in: w) }
        var t = 0.0
        let r = walk(s) { t += 0.005; return t }
        check(r.cut && r.rows.count > 5 && r.rows.count < 40 && r.ms <= 170, "\(r.rows.count) rows in \(r.ms) ms, and it says that some are missing")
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
}
