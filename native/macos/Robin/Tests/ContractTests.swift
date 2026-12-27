import AppKit

// The app's side of the messages in crates/robind/tests/fixtures/contracts.json, which robind's tests read too, and what
// Esc and `clear_ink` close. No panel comes on the screen and no key is taken from the Mac.

extension Tests {
    /// `to_app` or `to_daemon`.
    private static func contracts(_ side: String) -> [String: [String: Any]] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../crates/robind/tests/fixtures/contracts.json")
        let all = (try? JSONSerialization.jsonObject(with: Data(contentsOf: url))) as? [String: [String: [String: Any]]]
        return all?[side] ?? [:]
    }
    static func same(_ a: [String: Any]?, _ b: [String: Any]?) -> Bool {
        guard let a, let b else { return false }
        return (a as NSDictionary).isEqual(to: b)
    }

    static func contractTests() {
        looksOfATask()
        actionsOfATask()
        whatTheBarHears()
        whatTheBarSays()
        dotDrafts()
        do {
            try newSettings()
            try settingsRobindChanges()
            try providersAnswer()
        } catch { check(false, "the contract tests could not run: \(error)") }
        escClosesTheCardAndTheInk()
        escClosesAWholeAnswerAndItsInk()
        choiceCardsAndEsc()
        aNewRobindStartsClean()
        aCardThatAsksForAClick()
    }

    // MARK: tasks

    static func looksOfATask() {
        let m = contracts("to_app")
        let l = TaskLook(m["capture_screen"] ?? [:])
        check(l.task == "h3" && l.picture == .auto && l.width == 1280, "what a task asks of a look")
        check(l.settle == .init(base: "9f3a0c12", stable: true, own: "e9", maxMs: 1500), "and what it waits for")
        let old = TaskLook(["type": "capture_screen", "id": "l1", "ax": true])
        check(old.picture == .yes && old.settle == nil && old.task == nil, "an older look is answered at once, with a picture")
        check(TaskLook(["picture": "sometimes"]).picture == .yes, "a word of a newer robind costs no picture")

        // What a look of a task adds to `screen`, beside the elements.
        var want = contracts("to_daemon")["screen"] ?? [:]
        for k in ["type", "id", "elements"] { want[k] = nil }
        var s = TaskScreen(task: "h3", hash: "9f3a0c12")
        s.pid = 812; s.bundleID = "com.apple.mail"; s.window = 4411; s.cut = true; s.settled = .changed
        s.waitedMs = 96; s.walkMs = 31; s.alert = true
        s.menus = ["File", "Edit"]; s.running = ["Mail", "Safari"]; s.crop = CGRect(x: 100, y: 40, width: 1100, height: 760)
        check(same(s.fields, want), "the answer to a look of a task")
    }

    static func actionsOfATask() {
        let app = contracts("to_app"), daemon = contracts("to_daemon")
        func expect(_ k: String) -> Expect? { (app[k]?["expect"] as? [String: Any]).map(Expect.init) }
        let click = expect("act")
        check(click?.pid == 812 && click?.window == 4411 && click?.role == "AXButton" && click?.label == "Send" && click?.focus == nil && click?.defaultButton == nil, "what a click was judged on")
        check(expect("act_key")?.focus == .init(role: "AXTextArea", label: "Body") && expect("act_key")?.defaultButton == "Send", "what a key was judged on")

        func result(_ o: HOutcome, _ id: String, _ t: Double) -> [String: Any] { o.message(id).merging(["t_done": t]) { _, b in b } }
        var done = HOutcome(ok: true)
        check(Set(done.message("h1.1").keys) == ["type", "id", "ok", "t_done"], "an action of today is answered as today")
        done.undo = true
        done.after = After(pid: 812, app: "Mail", window: 4411, title: "New Message", layer: .sheet, dialog: "Save this draft?",
                           focus: .init(id: "e9", role: "AXTextArea", label: "Body", secure: false, text: true), defaultButton: "Send")
        check(same(result(done, "h3.7", 81234.5), daemon["act_result"]), "what was in front after an action")
        var cut = HOutcome(ok: false, error: "interrupted")
        cut.typed = 14
        check(same(result(cut, "h3.8", 81300.5), daemon["act_interrupted"]), "how much was typed before a stop")

        for keys in ["esc", "Escape", ["down", "esc"], ["esc"]] as [Any] { check(Hands.pressesEsc(["kind": "key", "keys": keys]), "\(keys) is Robin's own Esc") }
        for a in [["keys": ["down", "down"]], ["keys": "return"], ["kind": "click"]] as [[String: Any]] { check(!Hands.pressesEsc(a), "\(a) is not") }
        check(!Hands.pressesEsc(nil), "nor is nothing")
    }

    // MARK: the bar and the dot

    static func whatTheBarHears() {
        let m = contracts("to_app")
        let bar = BarLink { _ in }
        var tasks: [TaskState?] = [], heard: [HeardWords] = [], typed: [(String, TypedAs)] = []
        bar.onTask = { tasks.append($0) }
        bar.onHeard = { heard.append($0) }
        bar.onTyped = { typed.append(($0, $1)) }
        for k in ["task_state", "task_state_failed", "heard", "typed_ok"] { check(bar.receive(m[k] ?? [:]), "\(k) is for the bar") }
        for k in ["ink", "choice_card", "dot_draft", "provider_done"] { check(!bar.receive(m[k] ?? [:]), "\(k) is not") }
        check(tasks.count == 2, "each change of the task arrives once")
        let on = tasks.first ?? nil, end = tasks.last ?? nil
        check(on?.id == "h3" && on?.phase == .working && on?.label == "Pressing Save\u{2026}" && on?.step == 3 && on?.max == 40 && on?.actions == 9, "a running task")
        check(on?.ms == 12100 && on?.firstMs == 1400 && on?.model == "Haiku" && on?.fix == nil && on?.end == nil, "its times and model")
        check(end?.phase == .failed && end?.say == "Claude is signed out." && end?.end == "model" && end?.fix == .signIn && end?.firstMs == nil, "why it failed, and what mends it")
        check(heard == [HeardWords(["utt": 12, "text": "Robin, open Notes", "stage": "live"])], "the words so far")
        check(typed.count == 1 && typed[0].0 == "t1" && typed[0].1 == .task, "what the typed words were taken for")
        check(bar.receive(["type": "task_state", "id": "h4", "phase": "napping"]) && bar.task == end, "a phase of a newer robind changes nothing")
        bar.newDaemon()
        check(bar.task == nil && tasks.count == 3 && tasks[2] == nil, "a new robind has no task")
        bar.newDaemon()
        check(tasks.count == 3, "and says so once")
    }

    static func whatTheBarSays() {
        let want = contracts("to_daemon")
        var sent: [[String: Any]] = []
        let bar = BarLink { sent.append($0) }
        let id = bar.type("send this to Dana", pasted: [5..<9])
        check(sent[0]["t"] is Double, "when it was typed")
        sent[0]["t"] = 1000.5
        bar.listen(true)
        bar.press(.goOn)
        bar.focus(true)
        bar.prepare()
        for (i, k) in ["typed", "listen", "task", "bar", "prepare"].enumerated() { check(same(sent[i], want[k]), "\(k) as robind reads it") }
        check(id == "t1" && bar.type("again") == "t2", "each text has its own id")
    }

    static func dotDrafts() {
        var sent: [[String: Any]] = []
        let dot = DotLink(file: URL(fileURLWithPath: "/dev/null")) { sent.append($0) }
        guard let d = DotDraft(contracts("to_app")["dot_draft"] ?? [:]) else { return check(false, "a draft for the dot") }
        check(d == DotDraft(["ref": "d7", "text": "Plan a dinner with Dana for eight"]), "its text")
        dot.answer("d7", .typing)
        check(same(sent.last, contracts("to_daemon")["dot_drafted"]), "why not")
        dot.answer("d7", nil)
        check(same(sent.last, ["type": "dot_drafted", "ref": "d7", "ok": true]), "or that it was")
    }

    // MARK: settings

    static func newSettings() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../crates/robind/tests/fixtures/settings_state.json")
        guard let message = (try? JSONSerialization.jsonObject(with: Data(contentsOf: url))) as? [String: Any] else {
            return check(false, "could not read the Rust settings_state.json fixture as a JSON object")
        }
        let m = SettingsModel(files: nil)
        m.receive(message)
        check(m.number(.speechPauseMs) == 900 && m.text(.pointerSpeed) == "instant" && !m.isOn(.keepDrawings) && m.isOn(.instantCommands), "the new settings")
        check(m.value(.providers) == .object(["custom": .object(["base_url": .text("https://llm.example.com/v1"), "model": .text("org/model"), "images": .text("auto")])]), "a provider keeps the names of its fields")
        check(m.voiceAccuracy == .apple, "the reported voice_accuracy selects standard dictation")
        let s = try decoded(message)
        check(s.problem(.talkKey) == "value", "what is wrong with a value")
        for k in SettingKey.allCases where ![.brain, .speakAnswers, .voice, .ambientHelp, .notificationSummaries, .rememberPeople, .modelHands, .modelAnswers, .modelDrawing, .plannerPreview].contains(k) {
            check(s.settings.newer[k] != nil, "\(k.rawValue) is read")
        }
        check(s.handsPlanner == .init(saved: .init(value: true, source: "file", problem: nil), active: false, overridden: false),
              "hands_planner reports a saved choice of on, an active choice of off, and no override")
        check(m.isOn(.plannerPreview) && m.plannerPreviewStatus == "The preview is off now. Restart Robin to turn it on.",
              "the preview control shows the saved choice and explains when it takes effect")
        let models = (message["models"] as? [String: [String: Any]]) ?? [:]
        check(s.models?.hands.active == models["hands"]?["active"] as? String && s.models?.hands.active != nil, "the model that runs")
        check(s.choices?.count == (message["choices"] as? [Any])?.count && s.providers?.count == (message["providers"] as? [Any])?.count, "the choices and the providers")

        // An older robind sends none of it.
        let old = try decoded(change(fixture) { s in
            for k in ["models", "choices", "providers"] { s[k] = nil }
            s["settings"] = (s["settings"] as! [String: Any]).filter { ["brain", "speak_answers", "voice", "ambient_help", "notification_summaries", "remember_people"].contains($0.key) }
        })
        check(old.models == nil && old.value(.speechPauseMs) == .number(700) && old.value(.modelHands) == .null && old.value(.brain) == .text("codex"), "an older robind is still understood")
    }

    /// What robind says it changed lands in the file with its own JSON type.
    static func settingsRobindChanges() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-contracts-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let files = RobinFiles.standard(["HOME": dir.path], support: dir)
        let m = SettingsModel(files: files)
        // robind says it read the file, and the next change is written.
        m.send = { [weak m] msg in
            guard let id = msg["id"], msg["type"] as? String == "settings_reload" else { return }
            m?.receive(fixture.merging(["reply_to": id]) { _, b in b })
        }
        m.connected()
        m.receive(fixture)
        func file() -> [String: Any] { (try? SettingsFile.read(files.settings).json) ?? [:] }
        for k in ["settings_set_text", "settings_set_number", "settings_set_object"] {
            let c = contracts("to_app")[k] ?? [:], key = c["key"] as? String ?? ""
            m.receive(c)
            check(within { file()[key] != nil } && (file()[key] as? NSObject) == (c["value"] as? NSObject), "\(key) is in the file as robind said it")
        }
        let text = (try? String(contentsOf: files.settings, encoding: .utf8)) ?? ""
        check(text.contains("\"max_steps\" : 1,") || text.contains("\"max_steps\" : 1\n"), "a 1 is no true and no 1.0")
        m.receive(["type": "settings_set", "key": "speak_answers", "value": false])
        check(within { ((try? String(contentsOf: files.settings, encoding: .utf8)) ?? "").contains("\"speak_answers\" : false") }, "and a false is no 0")
    }

    static func providersAnswer() throws {
        let app = contracts("to_app"), daemon = contracts("to_daemon")
        let m = SettingsModel(files: nil)
        var sent: [[String: Any]] = [], reply = "provider_done"
        m.send = { [weak m] msg in
            sent.append(msg)
            guard let id = msg["id"], let r = app[reply] else { return }
            m?.receive(r.merging(["id": id]) { _, b in b })
        }
        m.connected()
        func ask(_ f: @escaping @MainActor () async -> ProviderDone?) -> ProviderDone? {
            var got: ProviderDone?, done = false
            Task { @MainActor in got = await f(); done = true }
            within { done }
            return got
        }
        func said(_ k: String) -> Bool { same(sent.last?.merging(["id": 0]) { _, b in b }, daemon[k]?.merging(["id": 0]) { _, b in b }) }
        check(ask { await m.testProvider("gemini", model: "gemini-3-flash") } == ProviderDone(["ok": true, "first_ms": 820.0]) && said("provider_test"), "a provider that answers")
        reply = "provider_done_failed"
        check(ask { await m.testProvider("ollama", model: "gemma4") }?.code == "not_running", "why one does not")
        reply = "provider_done_models"
        check(ask { await m.providerModels("ollama") }?.models == ["qwen3-vl:8b", "gemma4"] && said("provider_models"), "the models it has")
        m.providerKeyChanged("gemini")
        check(same(sent.last, daemon["provider_key_changed"]), "a new key")
        m.times.provider = 0.05
        reply = "none"
        check(ask { await m.providerModels("ollama") } == nil, "robind that says nothing is no answer")
    }

    // MARK: what Esc and clear_ink close

    /// The key without the Mac's.
    private final class TestKey: EscKey {
        var on = false
        override func enable() { on = true }
        override func disable() { on = false }
    }
    private final class TestChoice: CardWithButtons {
        var id: String?
        var takesKeys = false
        var frame: NSRect? { nil }
        func isUp(_ id: String) -> Bool { id == self.id }
    }

    /// An overlay whose panels stay off the screen, with the key, and what it reported.
    private final class Seen { var closed: [String] = [], esc = 0 }
    private static func overlay() -> (AnswerOverlay, TestKey, Seen) {
        func hidden(_ r: NSRect) -> NSPanel { HiddenPanel(contentRect: r, styleMask: .borderless, backing: .buffered, defer: true) }
        let key = TestKey(), seen = Seen()
        let o = AnswerOverlay(ink: Ink { r, _ in hidden(r) }, card: Card(panel: hidden(.zero)), esc: key)
        o.onAnswerClosed = { seen.closed.append($0) }
        o.onEsc = { seen.esc += 1 }
        return (o, key, seen)
    }
    private static var box: [[String: Any]] {
        let f = Coords.toAppKit(NSScreen.screens[0].frame)
        return [["kind": "box", "x": Double(f.midX), "y": Double(f.midY), "w": 80.0, "h": 20.0]]
    }

    static func escClosesTheCardAndTheInk() {
        let (o, key, seen) = overlay()
        check(!key.on, "Esc is the user's while nothing is up")
        o.showCard("Press Save.", ttlMs: 60_000, error: false)
        check(key.on, "Esc closes a card")
        let g = o.requestGen
        key.onPress?()
        check(!key.on && seen.esc == 1 && seen.closed.isEmpty && o.requestGen > g, "one Esc: the card is gone, and ink on its way is stale")

        o.draw(id: "l1", marks: box, snapped: 0, ttlMs: 60_000)
        check(o.ink.isUp && key.on, "Esc closes ink without a card")
        o.growCard(id: "l1", "It is")
        key.onPress?()
        check(!o.ink.isUp && !key.on && seen.closed == ["l1"] && seen.esc == 2, "both go at once, and robind hears of the text that was cut off")
        o.growCard(id: "l1", "It is the Save button.")
        o.showCard("It is the Save button.", ttlMs: 60_000, error: false, id: "l1")
        check(!key.on, "the rest of that answer stays away")

        o.draw(id: "l2", marks: box, snapped: 0, ttlMs: 60_000)
        o.showCard("Here.", ttlMs: 60_000, error: false, id: "l2")
        o.clear()
        check(!o.ink.isUp && !key.on && seen.closed == ["l1"] && seen.esc == 2, "clear_ink closes both, and is no Esc")

        o.draw(id: "l3", marks: box, snapped: 0, ttlMs: 100)
        check(within { !o.ink.isUp } && !key.on, "ink that runs out gives Esc back")
        o.draw(id: "l4", marks: [["kind": "box", "x": -90_000.0, "y": -90_000.0, "w": 5.0, "h": 5.0]], snapped: 0, ttlMs: 60_000)
        check(!key.on, "ink that is on no screen takes no Esc")
    }

    static func escClosesAWholeAnswerAndItsInk() {
        let (o, key, seen) = overlay()
        o.showCard("It is the Save button.", ttlMs: 60_000, error: false, id: "l1")
        o.showCard("Mail is open.", ttlMs: 60_000, error: false)
        key.onPress?()
        check(seen.closed == ["l1"], "Esc on a card without an id closes the whole answer under it")
        o.draw(id: "l2", marks: box, snapped: 0, ttlMs: 60_000)
        key.onPress?()
        o.showCard("Here.", ttlMs: 60_000, error: false, id: "l2")
        check(seen.closed == ["l1", "l2"] && !key.on, "Esc on the marks of an answer closes the text that is still to come")

        o.draw(id: "l3", marks: box, snapped: 0, ttlMs: 60_000)
        o.letEscThrough()
        check(!key.on, "a task's own Esc goes to the app, though ink is up")
        o.draw(id: "l3", marks: box, snapped: 0, ttlMs: 60_000)
        key.onPress?()
        check(!key.on && o.ink.isUp && seen.closed.count == 2 && seen.esc == 2, "new ink does not take it back, and nothing is closed or counted")
        check(within { key.on }, "then the user's Esc counts again")
    }

    static func choiceCardsAndEsc() {
        let (o, key, _) = overlay(), card = TestChoice()
        o.choice = card
        o.showCard("Press Save.", ttlMs: 60_000, error: false)
        card.id = "p1"
        card.takesKeys = true
        o.draw(id: "l1", marks: box, snapped: 0, ttlMs: 60_000)
        check(!key.on, "Esc answers the card with buttons")
        card.id = nil
        card.takesKeys = false
        o.choiceGone("p1")
        check(key.on && o.ink.isUp, "then it is the ink's again, which stays")
        o.clear()

        card.id = "gd1"
        o.draw(id: "gd1", marks: box, snapped: 0, ttlMs: 60_000)
        check(o.ink.isUp && !key.on, "the ink of a card that leaves Esc alone does too")
        card.id = nil
        o.choiceGone("gd1")
        check(!o.ink.isUp, "and goes with its card")
    }

    static func aNewRobindStartsClean() {
        let (o, key, seen) = overlay()
        o.growCard(id: "l1", "It is")
        key.onPress?()
        o.newDaemon()
        o.growCard(id: "l1", "Another answer")
        check(key.on && seen.closed == ["l1"], "the first answer of a new robind has an old id, and shows")
        o.newDaemon()
        check(!key.on, "a new robind has no card up")
    }

    static func aCardThatAsksForAClick() {
        var k = ChoiceKeys(clickOnly: true)
        check(k.press(36, ours: true, plain: true, repeated: false, age: 5) == .none, "Return does not answer it")
        check(k.press(53, ours: true, plain: true, repeated: false, age: 5) == .no, "Esc still says no")
    }
}
