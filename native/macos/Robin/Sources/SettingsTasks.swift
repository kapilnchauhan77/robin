import AppKit
import SwiftUI

/// The Tasks tab: who does the clicking and typing, how long a task runs before it asks, and what happens when the user
/// takes over. Rows of SettingsRows.swift only (docs/ui.md 5.1).
struct TasksTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        SettingsGroup(title: "Tasks") {
            modelRow
            steps
            takeOver
        }
    }

    // MARK: model

    /// "Opus · Claude is signed out": a row that can't be picked says why.
    static func menuTitle(_ r: BarPick) -> String { r.ready || r.reason == nil ? r.name : "\(r.name) \u{00B7} \(r.reason ?? "")" }

    private var modelRow: some View {
        let rows = model.taskModels, picked = model.taskModel
        let shown = BarPick.title(of: picked, in: rows)
        return SettingsRow(title: "Model for tasks", sub: "Picks who does the clicking and typing. It does not change who answers questions.",
                           error: model.fault(.modelHands) ?? model.problem(.modelHands)) {
            SaveLabel(model: model, row: .modelHands)
            MenuButton(name: "Model for tasks", value: shown) {
                ForEach(rows, id: \.value) { r in
                    Button {
                        model.pickTaskModel(r.value)
                    } label: {
                        if r.value == picked { Label(TasksTab.menuTitle(r), systemImage: "checkmark") } else { Text(TasksTab.menuTitle(r)) }
                    }
                    .disabled(!r.ready)
                }
            }
            .disabled(!model.live || rows.isEmpty)
        }
    }

    // MARK: steps

    static let stepChoices = [15, 40, 100, 200]

    private var steps: some View {
        let n = Int(model.number(.maxSteps) ?? 40)
        let all = Array(Set(TasksTab.stepChoices + [n])).sorted()
        return SettingsRow(title: "Stop and ask after", sub: "Robin says how far it got and waits for Go on.",
                           error: model.fault(.maxSteps) ?? model.problem(.maxSteps)) {
            SaveLabel(model: model, row: .maxSteps)
            PopUp(name: "Stop and ask after", shown: "\(n) steps", picked: n, choices: all.map { ($0, "\($0) steps") }) { model.set(.maxSteps, .number(Double($0))) }
                .disabled(!model.live)
        }
    }

    // MARK: take over

    static let takeOverChoices: [(value: String, title: String)] = [("wait", "Wait for me"), ("resume", "Go on when I stop"), ("off", "Don\u{2019}t pause")]

    private var takeOver: some View {
        let v = model.text(.takeOver) ?? "wait"
        let all = TasksTab.takeOverChoices
        return SettingsRow(title: "After I take over", sub: "What a task does when you use the mouse or keyboard. Esc twice always stops it.",
                           error: model.fault(.takeOver) ?? model.problem(.takeOver)) {
            SaveLabel(model: model, row: .takeOver)
            PopUp(name: "After I take over", shown: all.first { $0.value == v }?.title ?? v, picked: v, choices: all) { model.set(.takeOver, .text($0)) }
                .disabled(!model.live)
        }
    }
}

/// The wait after the user stops talking (`speech_pause_ms`), in the General tab under Voice.
struct SpeechPauseRow: View {
    @ObservedObject var model: SettingsModel
    static let choices = [400, 600, 700, 800, 1000, 1500, 2000]

    var body: some View {
        let ms = Int(model.number(.speechPauseMs) ?? 700)
        let all = Array(Set(SpeechPauseRow.choices + [ms])).sorted()
        SettingsRow(title: "Wait after I stop talking", sub: "A longer wait gives a slow sentence time to end. A clear command is not slowed.",
                    error: model.fault(.speechPause) ?? model.problem(.speechPauseMs)) {
            SaveLabel(model: model, row: .speechPause)
            PopUp(name: "Wait after I stop talking", shown: SpeechPauseRow.title(ms), picked: ms, choices: all.map { ($0, SpeechPauseRow.title($0)) }) {
                model.set(.speechPauseMs, .number(Double($0)))
            }
            .disabled(!model.live)
        }
    }

    static func title(_ ms: Int) -> String { String(format: "%g s", Double(ms) / 1000) }
}

/// A row for a key combination: the one that is set, a button to record another, and Clear.
struct KeyRow: View {
    @ObservedObject var model: SettingsModel
    var key: SettingKey
    var row: RowID
    var title: String
    var sub: String
    /// What a row with no key says.
    var none = "Not set"

    var body: some View {
        let text = model.text(key) ?? ""
        SettingsRow(title: title, sub: sub, error: model.fault(row) ?? model.problem(key)) {
            SaveLabel(model: model, row: row)
            KeyRecorder(name: title, shown: Shortcut(text)?.symbols ?? none) { model.setKey(key, $0) }
                .disabled(!model.live)
            PushButton("Clear") { model.setKey(key, "") }
                .disabled(!model.live || text.isEmpty)
                .accessibilityLabel("Clear \(title)")
        }
    }
}

/// A button that takes the next key combination. Esc cancels. A key without Control, Option or Command is refused with
/// the reason, because it would take a letter from every app.
struct KeyRecorder: View {
    var name: String
    var shown: String
    var record: (String) -> Void
    // Select the property wrapper on toolchains that ship the State macro declaration without its plugin.
    private typealias RecorderState<Value> = SwiftUI.State<Value>
    @RecorderState private var recording = false
    @RecorderState private var hint: String?
    @RecorderState private var monitor: Any?

    var body: some View {
        HStack(spacing: 8) {
            if let hint { Text(hint).font(.callout).foregroundStyle(Look.bad) }
            PushButton(recording ? "Press the keys\u{2026}" : shown) { recording ? stop() : start() }
                .accessibilityLabel("\(name), \(shown)")
                .accessibilityHint(recording ? "Press the new keys, or Esc to cancel" : "Starts recording a new key combination")
        }
        .onDisappear(perform: stop)
    }

    private func start() {
        hint = nil
        recording = true
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
            let used = MainActor.assumeIsolated { handle(e) == nil }
            return used ? nil : e
        }
    }

    private func stop() {
        if let m = monitor { NSEvent.removeMonitor(m) }
        monitor = nil
        recording = false
    }

    /// nil: the key was used.
    private func handle(_ e: NSEvent) -> NSEvent? {
        guard recording else { return e }
        if e.keyCode == 53 { stop(); return nil }
        let f = e.modifierFlags.intersection(.deviceIndependentFlagsMask)
        var mods: Shortcut.Mods = []
        if f.contains(.control) { mods.insert(.ctrl) }
        if f.contains(.option) { mods.insert(.alt) }
        if f.contains(.command) { mods.insert(.cmd) }
        if f.contains(.shift) { mods.insert(.shift) }
        guard let s = Shortcut(keyCode: Int(e.keyCode), mods: mods) else {
            hint = "Use Control, Option or Command with a key."
            return nil
        }
        stop()
        record(s.text)
        return nil
    }
}
