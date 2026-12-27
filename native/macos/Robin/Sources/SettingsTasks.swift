import AppKit
import SwiftUI

/// The Tasks tab: which models work, how long a task runs before it asks, what happens when the user takes over, how it
/// shows on screen and what Robin knows about single apps. Rows of SettingsRows.swift only (docs/ui.md 5.1).
struct TasksTab: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        SettingsGroup(title: "Models", foot: "A pick reaches the next request. A task, answer or drawing that is running keeps its model.") {
            ModelRow(model: model, role: .hands)
            ModelRow(model: model, role: .answers)
            ModelRow(model: model, role: .drawing)
            effort
            fallback
        }
        SettingsGroup(title: "Tasks") {
            steps
            takeOver
            SwitchRow(model: model, key: .instantCommands, title: "Do simple commands at once",
                      sub: "Plain commands such as \u{201C}undo\u{201D} or \u{201C}new tab\u{201D} run right away, without the model.")
            if let status = model.plannerPreviewStatus, let planner = model.state?.handsPlanner {
                let title = "Run several steps per reply (Preview)"
                let detail = [model.fault(.plannerPreview), status, "Robin still asks for approval when required."]
                    .compactMap { $0 }.joined(separator: " ")
                SettingsRow(title: title, sub: detail) {
                    SaveLabel(model: model, row: .plannerPreview).disabled(planner.overridden)
                    SwitchControl(title, planner.saved.value) { model.set(.plannerPreview, .bool($0)) }
                        .disabled(!model.plannerPreviewEditable)
                        .accessibilityHint(detail)
                }
            }
        }
        SettingsGroup(title: "On screen") {
            pointer
            SwitchRow(model: model, key: .keepDrawings, title: "Keep drawings until the next request",
                      sub: "Off: the marks Robin draws fade by themselves.")
            screenshots
            width
        }
        AppNotesGroup(model: model)
    }

    /// "Opus \u{00B7} Claude is signed out": a row that can't be picked says why.
    static func menuTitle(_ r: BarPick) -> String { r.ready || r.reason == nil ? r.name : "\(r.name) \u{00B7} \(r.reason ?? "")" }

    // MARK: models

    static let effortChoices: [(value: String, title: String)] = [("auto", "Automatic"), ("low", "Low"), ("medium", "Medium"), ("high", "High")]

    private var effort: some View {
        ChoiceRow(model: model, key: .effort, title: "Effort", sub: "How hard the model thinks. Automatic is low, and medium when a task gets hard. Applies to the next request.",
                  picked: model.text(.effort) ?? "auto", choices: TasksTab.effortChoices) { .text($0) }
    }

    private var fallback: some View {
        let own = ModelRole.allCases.filter { model.atAddressOfOwn(model.text($0.key)) }.map(\.noun.plural)
        let list = own.dropLast().joined(separator: ", ") + (own.count > 1 ? " and " : "") + (own.last ?? "")
        let sub = "If a model you picked fails, Robin asks the AI you are signed in to, Claude or Codex. Off: it stops and asks you."
            + " Never for a model at an address you set, such as Ollama." + (own.isEmpty ? "" : " Not used now for \(list).")
        return SwitchRow(model: model, key: .modelFallback, title: "Use Claude or Codex if my model fails", sub: sub, off: model.state?.models == nil)
    }

    // MARK: steps

    static let stepChoices = [15, 40, 100, 200]

    private var steps: some View {
        let n = Int(model.number(.maxSteps) ?? 40)
        let all = Array(Set(TasksTab.stepChoices + [n])).sorted()
        return ChoiceRow(model: model, key: .maxSteps, title: "Stop and ask after", sub: "Robin says how far it got and waits for Go on. Applies to the next task.",
                         picked: n, choices: all.map { ($0, "\($0) steps") }) { .number(Double($0)) }
    }

    // MARK: take over

    static let takeOverChoices: [(value: String, title: String)] = [("wait", "Wait for me"), ("resume", "Go on when I stop"), ("off", "Don\u{2019}t pause")]

    private var takeOver: some View {
        ChoiceRow(model: model, key: .takeOver, title: "After I take over", sub: "What a task does when you use the mouse or keyboard. Esc twice always stops it.",
                  picked: model.text(.takeOver) ?? "wait", choices: TasksTab.takeOverChoices) { .text($0) }
    }

    // MARK: on screen

    static let pointerChoices: [(value: String, title: String)] = [("instant", "Instant"), ("fast", "Fast"), ("balanced", "Balanced"), ("slow", "Slow")]
    static let screenshotChoices: [(value: String, title: String)] = [("auto", "When needed"), ("always", "Every step"), ("never", "Never")]
    /// The widths robind takes.
    static let widthChoices = [1024, 1280, 1568]

    private var pointer: some View {
        ChoiceRow(model: model, key: .pointerSpeed, title: "Pointer speed", sub: "How the pointer travels to a click. A slower one is easier to follow.",
                  picked: model.text(.pointerSpeed) ?? "instant", choices: TasksTab.pointerChoices) { .text($0) }
    }

    private var screenshots: some View {
        ChoiceRow(model: model, key: .screenshots, title: "Screenshots",
                  sub: "When Robin looks at the screen as a picture. Never: it reads only the text on screen, and some tasks can\u{2019}t finish. Applies to the next look.",
                  picked: model.text(.screenshots) ?? "auto", choices: TasksTab.screenshotChoices) { .text($0) }
    }

    private var width: some View {
        let w = TasksTab.widthRow(screenshots: model.text(.screenshots))
        return ChoiceRow(model: model, key: .screenshotWidth, title: "Screenshot width", sub: w.sub,
                         picked: Int(model.number(.screenshotWidth) ?? 1280), choices: TasksTab.widthChoices.map { ($0, "\($0) px") }, off: w.off) { .number(Double($0)) }
    }

    /// The width has no use while Robin takes no screenshots.
    static func widthRow(screenshots: String?) -> (off: Bool, sub: String) {
        screenshots == "never" ? (true, "Not used while screenshots are Never.")
            : (false, "A wider picture shows more detail and takes longer to send. Applies to the next look.")
    }
}

/// The models a role can have.
enum ModelRole: String, CaseIterable, Sendable {
    case hands, answers, drawing

    var key: SettingKey {
        switch self {
        case .hands: .modelHands
        case .answers: .modelAnswers
        case .drawing: .modelDrawing
        }
    }
    var title: String {
        switch self {
        case .hands: "Model for tasks"
        case .answers: "Model for answers"
        case .drawing: "Model for drawing"
        }
    }
    var blurb: String {
        switch self {
        case .hands: "Does the clicking and typing. It does not change who answers questions."
        case .answers: "Answers questions about the screen, and runs lessons and ambient help."
        case .drawing: "Draws diagrams."
        }
    }
    /// What one request of it is called.
    var noun: Noun {
        switch self {
        case .hands: Noun(one: "task", plural: "tasks")
        case .answers: Noun(one: "answer", plural: "answers")
        case .drawing: Noun(one: "drawing", plural: "drawings")
        }
    }
    struct Noun: Sendable { var one: String, plural: String }
    /// The variable that decides before Settings does (docs/BRAINS.md).
    var env: String { self == .hands ? "ROBIN_HANDS_BRAIN" : "ROBIN_BRAIN" }
}

/// What a model row shows and whether it can change, worked out from robind's message.
struct ModelRoleState: Equatable {
    var rows: [BarPick]
    var picked: String?
    /// What the button says.
    var shown: String
    /// The variable that sets it.
    var fixedBy: String?
    var sub: String
    var enabled: Bool
}

extension SettingsModel {
    /// robind reports this key. An older one does not know the keys it was not built for.
    func reported(_ k: SettingKey) -> Bool { state?.settings.newer[k] != nil }

    /// An environment variable sets the key, so the file can't.
    func lockedByEnvironment(_ k: SettingKey) -> Bool { state?.settings.newer[k]?.source == "env" }

    /// The row can't be used now: robind is away, or it doesn't have the key, or a variable sets it.
    func taskLocked(_ k: SettingKey) -> Bool { !live || !reported(k) || lockedByEnvironment(k) }

    /// What the row says: why it can't change, else its own text.
    func taskNote(_ k: SettingKey, _ normal: String) -> String {
        if state != nil && !reported(k) { return "This version of Robin\u{2019}s helper doesn\u{2019}t have this setting." }
        if lockedByEnvironment(k) { return "Set by an environment variable, so it can\u{2019}t change here." }
        return normal
    }

    static let ownAddressProviders: Set<String> = ["ollama", "lmstudio", "custom", "custom-openai"]

    /// The pick runs at an address the user set: on this Mac or on their network. `model_fallback` never covers it.
    func atAddressOfOwn(_ value: String?) -> Bool {
        guard let value, let id = value.split(separator: "/", maxSplits: 1).first.map(String.init) else { return false }
        if SettingsModel.ownAddressProviders.contains(id) { return true }
        let place = state?.providers?.first { $0.id == id }?.place
        return place == "this_mac" || place == "network"
    }

    func pickModel(_ r: ModelRole, _ v: String?) { set(r.key, v.map { .text($0) } ?? .null) }

    func modelRole(_ r: ModelRole) -> ModelRoleState {
        let rows = models(for: r), picked = text(r.key)
        let entry: SettingsState.Model? = switch r {
        case .hands: state?.models?.hands
        case .answers: state?.models?.answers
        case .drawing: state?.models?.drawing
        }
        let active = state?.modelName(entry?.active)
        // ROBIN_BRAIN decides answers and drawing even when the model's own entry doesn't say so.
        let fixed = entry?.source == "env" || (r != .hands && brainFixed)
        var shown = BarPick.title(of: picked, in: rows)
        var sub = r.blurb
        if state != nil && state?.models == nil {
            sub = "This version of Robin\u{2019}s helper can\u{2019}t pick a model."
        } else if fixed {
            if let active { shown = active }
            sub = (active.map { "Running \($0). " } ?? "") + "Set by \(r.env), so it can\u{2019}t change here."
        } else if state != nil {
            let busy = state?.work.busy == true || state?.busy?.contains("task") == true
            if active == nil {
                sub += " No model is ready for this."
            } else if r == .hands, busy, picked != nil, let active, active != shown {
                sub += " The task now running keeps \(active). \(shown) starts with the next task."
            } else if let active {
                sub += " Next \(r.noun.one) uses \(active)."
            }
        }
        return ModelRoleState(rows: rows, picked: picked, shown: shown, fixedBy: fixed ? r.env : nil, sub: sub,
                              enabled: live && !rows.isEmpty && !fixed)
    }
}

/// A model pick of one role.
struct ModelRow: View {
    @ObservedObject var model: SettingsModel
    var role: ModelRole

    var body: some View {
        let s = model.modelRole(role)
        SettingsRow(title: role.title, sub: s.sub, error: model.fault(role.key.row) ?? model.problem(role.key)) {
            SaveLabel(model: model, row: role.key.row)
            MenuButton(name: role.title, value: s.shown) {
                ForEach(Array(s.rows.enumerated()), id: \.offset) { i, r in
                    // A line between the models of one company and the next.
                    if i > 0, r.group != s.rows[i - 1].group { Divider() }
                    Button {
                        model.pickModel(role, r.value)
                    } label: {
                        if r.value == s.picked { Label(TasksTab.menuTitle(r), systemImage: "checkmark") } else { Text(TasksTab.menuTitle(r)) }
                    }
                    .disabled(!r.ready)
                }
            }
            .disabled(!s.enabled)
        }
    }
}

/// A pop-up of one key of settings.json with fixed values.
struct ChoiceRow<Value: Hashable>: View {
    @ObservedObject var model: SettingsModel
    var key: SettingKey
    var title: String
    var sub: String
    var picked: Value
    var choices: [(value: Value, title: String)]
    /// Can't be used for a reason that `sub` says.
    var off = false
    var value: (Value) -> SettingValue

    var body: some View {
        SettingsRow(title: title, sub: model.taskNote(key, sub), error: model.fault(key.row) ?? model.problem(key)) {
            SaveLabel(model: model, row: key.row)
            PopUp(name: title, shown: choices.first { $0.value == picked }?.title ?? "\(picked)", picked: picked, choices: choices) { model.set(key, value($0)) }
                .disabled(model.taskLocked(key) || off)
        }
    }
}

/// A switch of one key of settings.json.
struct SwitchRow: View {
    @ObservedObject var model: SettingsModel
    var key: SettingKey
    var title: String
    var sub: String
    var off = false

    var body: some View {
        SettingsRow(title: title, sub: model.taskNote(key, sub), error: model.fault(key.row) ?? model.problem(key)) {
            SaveLabel(model: model, row: key.row)
            SwitchControl(title, model.isOn(key)) { model.set(key, .bool($0)) }.disabled(model.taskLocked(key) || off)
        }
    }
}

// MARK: app notes

/// ~/Robin/apps.md: one entry for each app the user wrote notes for. Nothing is written before Save.
struct AppNotesGroup: View {
    @ObservedObject var model: SettingsModel
    @FocusState private var onNotes: Bool

    var body: some View {
        SettingsGroup(title: "App notes",
                      foot: "Short notes Robin reads when it works in an app, kept in ~/Robin/apps.md. Yours replace Robin\u{2019}s own for that app. An app with no note gets none.") {
            switch model.apps {
            case nil: SettingsRow(title: "Unknown", dim: true)
            case .tooBig?:
                SettingsRow(title: "", error: "apps.md is over 64 KiB, which is more than Robin reads. Shorten it in the file.", spoken: "App notes") {
                    PushButton("Show apps.md") { model.show(.appNotes) }
                }
            case .unreadable?:
                SettingsRow(title: "", error: "Robin can\u{2019}t read apps.md.", spoken: "App notes") { PushButton("Show apps.md") { model.show(.appNotes) } }
            case .missing?, .entries?:
                ForEach(model.apps?.items ?? [], id: \.id) { entry($0) }
                if let d = model.appDraft { editor(d) }
                add
            }
        }
    }

    private func entry(_ e: AppNotes.Entry) -> some View {
        let name = model.appTitle(e.id)
        let sub = switch e.locked {
        case .twice?: AppNotes.words(.twice)
        case .tooLong?: "Longer than Robin reads: \(AppNotes.noteLimit) notes of \(AppNotes.characterLimit) characters. Edit it in the file."
        case nil: e.notes.isEmpty ? "No note. Robin\u{2019}s own note for this app is off." : AppNotes.preview(e.notes)
        }
        let idle = model.appsEditable && model.appDraft == nil
        return SettingsRow(title: name, sub: sub, spoken: "Notes for \(name)") {
            if e.locked != nil { PushButton("Show apps.md") { model.show(.appNotes) } } else { PushButton("Edit") { model.editApp(e.id) }.disabled(!idle) }
            if e.locked != .twice { RemoveButton(name: "Remove the notes for \(name)") { model.askToRemoveApp(e.id) }.disabled(!idle) }
        }
    }

    private var add: some View {
        let none = (model.apps?.items.isEmpty ?? true) && model.appDraft == nil
        return SettingsRow(title: none ? "No apps" : "", error: model.appDraft == nil ? model.fault(.appNotes) : nil, dim: true, spoken: none ? "No apps" : "Add app") {
            if model.appDraft == nil { SaveLabel(model: model, row: .appNotes) }
            MenuButton(name: "Add app\u{2026}") {
                ForEach(model.appsToAdd, id: \.bundleID) { a in Button(a.name) { model.addApp(a.bundleID) } }
            }
            .disabled(!model.appsEditable || model.installedApps == nil || model.appDraft != nil)
        }
    }

    private func editor(_ d: SettingsModel.AppDraft) -> some View {
        let name = model.appTitle(d.id)
        return VStack(alignment: .leading, spacing: 7) {
            Text("Notes for \(name)").font(.body).foregroundStyle(Look.text).accessibilityAddTraits(.isHeader)
            TextEditor(text: Binding(get: { model.appDraft?.text ?? "" }, set: { model.changeAppDraft($0) }))
                .font(.body)
                .lineSpacing(2)
                .foregroundStyle(Look.text)
                .scrollContentBackground(.hidden)
                .padding(.horizontal, 4)
                .padding(.vertical, 7)
                .frame(height: 86)
                .focused($onNotes)
                .fieldPlate(focused: onNotes)
                .disabled(d.saving)
                .accessibilityLabel("Notes for \(name)")
                .onAppear { onNotes = true }
            if let why = d.problem {
                ErrorText(why)
            } else if d.notes.isEmpty {
                SmallText("Empty: Robin uses no note for this app, not even its own.", widest: .infinity)
            } else {
                SmallText("One note a line, up to \(AppNotes.noteLimit) lines of \(AppNotes.characterLimit) characters.", widest: .infinity)
            }
            RowLayout {
                if d.conflict { ErrorText(AppNotes.words(.changed)) } else if let why = model.fault(.appNotes) { ErrorText(why) } else { Color.clear.frame(height: 1) }
                HStack(spacing: 8) {
                    SaveLabel(model: model, row: .appNotes)
                    if d.conflict {
                        PushButton("Use the file") { model.useAppFile() }
                        PushButton("Keep mine") { model.keepMyApp() }
                    } else {
                        PushButton("Cancel") { model.cancelAppDraft() }.disabled(d.saving)
                        PushButton(d.notes.isEmpty ? "Turn note off" : "Save", accent: true) { model.saveApp() }.disabled(!d.usable || !model.appsEditable)
                    }
                }
            }
            .frame(minHeight: 24)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Notes for \(name)")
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

    private static let openPresets: [Shortcut] = [
        Shortcut(mods: [.ctrl, .alt], key: "space"),
        Shortcut(mods: .ctrl, key: "space"),
        Shortcut(mods: .alt, key: "space"),
        Shortcut(mods: [.cmd, .shift], key: "space")
    ]

    var recorder: KeyRecorder {
        let current = Shortcut(model.text(key) ?? "")
        return KeyRecorder(name: title, shown: current?.symbols ?? none, presets: presetMenu(current)) {
            model.setKey(key, $0)
        }
    }

    private func presetMenu(_ current: Shortcut?) -> PopUp<String?>? {
        guard key == .shortcut else { return nil }
        let choices = Self.openPresets.map { (value: Optional($0.text), title: $0.symbols) }
        let picked = current.flatMap { Self.openPresets.contains($0) ? $0.text : nil }
        return PopUp(name: "\(title) presets", shown: "Presets", picked: picked, choices: choices) { chosen in
            if let chosen { model.setKey(key, chosen) }
        }
    }

    var body: some View {
        let text = model.text(key) ?? ""
        SettingsRow(title: title, sub: sub, error: model.fault(row) ?? model.problem(key)) {
            SaveLabel(model: model, row: row)
            recorder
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
    var presets: PopUp<String?>?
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
            if let presets { presets.disabled(recording) }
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
