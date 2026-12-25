import SwiftUI

struct PrivacyTab: View {
    @ObservedObject var model: SettingsModel
    @FocusState private var onWords: Bool
    private static let example = "Name an action and what it touches, for example: send invoice"

    var body: some View {
        sent
        ignored
        rules
        kept
    }

    private var editable: Bool { model.live && model.rulesReadable }

    // MARK: sent

    private var sent: some View {
        let access = model.permissions.accessibility
        return SettingsGroup(title: "Sent without being asked") {
            SettingsRow(title: "Ambient help",
                        sub: "While you work, sends talk in the room and the text of the front window to Codex or Claude, to offer facts and next steps.",
                        error: model.fault(.ambient) ?? model.problem(.ambientHelp)) {
                SaveLabel(model: model, row: .ambient)
                SettingSwitch(model: model, key: .ambientHelp, name: "Ambient help")
            }
            SettingsRow(title: "Notification summaries",
                        sub: (access ? "" : "Needs Accessibility. ") + "Sends the text of your notifications to Codex or Claude, to tell you which ones need you.",
                        error: model.fault(.summaries) ?? model.problem(.notificationSummaries)) {
                SaveLabel(model: model, row: .summaries)
                if !access { PushButton("Allow Accessibility") { model.requestAccessibility() } }
                // On without the permission: it can still be turned off.
                SettingSwitch(model: model, key: .notificationSummaries, name: "Notification summaries")
                    .disabled(!access && !model.isOn(.notificationSummaries))
            }
        }
    }

    // MARK: ignored apps

    private var ignored: some View {
        SettingsGroup(title: "Apps Robin ignores", foot: "Robin doesn’t look at these apps, act in them or read their notifications.") {
            ForEach(model.rulesReadable ? model.ignoredApps : [], id: \.self) { app in
                SettingsRow(title: app, sub: model.isMissing(app) ? "No app with this name on this Mac" : "") {
                    RemoveButton(name: "Remove \(app) from ignored apps") { model.stopIgnoring(app) }.disabled(!editable)
                }
            }
            if model.isCut(.ignoreApps) { more }
            let empty = !model.rulesReadable ? "Unknown" : model.ignoredApps.isEmpty ? "No apps" : ""
            SettingsRow(title: empty, error: model.fault(.apps), dim: true, spoken: empty.isEmpty ? "Add app" : empty) {
                SaveLabel(model: model, row: .apps)
                MenuButton(name: "Add app…") {
                    ForEach(model.appsToIgnore, id: \.self) { app in
                        Button(app) { model.ignore(app) }
                    }
                }
                .disabled(!editable || model.installedApps == nil)
            }
        }
    }

    // MARK: rules

    private var rules: some View {
        SettingsGroup(title: "Rules",
                      foot: "Rules cover tasks where Robin clicks, types or uses a connector. Direct commands such as “Robin, open Safari” are not checked. Robin always asks before it sends, pays or deletes.") {
            if model.rulesReadable {
                ForEach(model.rules(.never), id: \.self) { rule($0, "Never ", .never) }
                ForEach(model.rules(.askFirst), id: \.self) { rule($0, "Ask first: ", .askFirst) }
                if model.isCut(.never) || model.isCut(.askFirst) { more }
            } else {
                SettingsRow(title: "Unknown", dim: true)
            }
            if model.notes[.rules] != nil {
                SettingsRow(title: "", error: model.fault(.rules), spoken: "Rules") { SaveLabel(model: model, row: .rules) }
            }
            draft
        }
    }

    /// robind lists only so many.
    private var more: some View {
        SettingsRow(title: "The rest is in rules.md", dim: true) { PushButton("Show rules.md") { model.show(.rules) } }
    }

    private func rule(_ r: SettingsState.Rules.Rule, _ start: String, _ s: RulesFile.Section) -> some View {
        // The app's name is in backticks in the file.
        let title = start + r.text.replacingOccurrences(of: "`", with: "")
        return SettingsRow(title: title, sub: PrivacyTab.words(r.words) ?? PrivacyTab.example) {
            RemoveButton(name: "Remove \(title)") { model.removeRule(r, s) }.disabled(!editable)
        }
    }

    /// Which words of a rule count. nil: none does.
    static func words(_ w: [String]) -> String? {
        switch w.count {
        case 0: nil
        case 1: "When an action has the word: \(w[0])"
        default: "When an action has all of these words: \(w.joined(separator: ", "))"
        }
    }

    private var draft: some View {
        let d = model.draft
        return VStack(alignment: .leading, spacing: 6) {
            RowLayout {
                // In a narrow window the three parts and the button share two lines.
                HStack(spacing: 8) {
                    PopUp(name: "Never or ask first", shown: d.never ? "Never" : "Ask first", picked: d.never,
                          choices: [(true, "Never"), (false, "Ask first")]) { v in model.changeDraft { $0.never = v } }
                    if d.action.isEmpty { otherWords } else {
                        MenuButton(name: "Action", value: RuleDraft.actions.first { $0.line == d.action }?.title) { actions }
                    }
                    PopUp(name: "App", shown: d.app.isEmpty ? "in any app" : "in \(d.app)", picked: d.app,
                          choices: [("", "in any app")] + (model.installedApps ?? []).map { ($0.name, "in \($0.name)") }) { v in model.changeDraft { $0.app = v } }
                }
                PushButton("Add rule") { model.addRule() }.disabled(!d.usable || !editable)
            }
            if d.action.isEmpty {
                if let w = PrivacyTab.words(d.words ?? []) { SmallText(w) } else if d.words != nil || d.other.isEmpty { SmallText(PrivacyTab.example) }
            }
        }
        .disabled(!editable)
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .frame(minHeight: 38)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("New rule")
    }

    private var actions: some View {
        Picker("Action", selection: Binding(get: { model.draft.action }, set: { v in model.changeDraft { $0.action = v } })) {
            ForEach(RuleDraft.actions, id: \.line) { Text($0.title).tag($0.line) }
            Divider()
            Text("Other words…").tag("")
        }
        .pickerStyle(.inline)
        .labelsHidden()
    }

    /// The pop-up becomes a text field, with the list still at its end.
    private var otherWords: some View {
        HStack(spacing: 4) {
            TextField("Words of the rule", text: Binding(get: { model.draft.other }, set: { v in model.changeDraft { $0.other = v } }), prompt: Text(""))
                .textFieldStyle(.plain)
                .font(.body)
                .foregroundStyle(Look.text)
                .labelsHidden()
                .focused($onWords)
                .onAppear { onWords = true }
                .onSubmit { model.addRule() }
            Menu { actions } label: { Image(systemName: "chevron.down").font(.system(size: 9, weight: .medium)).foregroundStyle(Look.quiet) }
                .menuStyle(.button)
                .buttonStyle(.plain)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("Action")
        }
        .padding(.horizontal, 8)
        .frame(width: 170, height: 24)
        .fieldPlate(focused: onWords)
    }

    // MARK: kept

    private var kept: some View {
        SettingsGroup(title: "Kept on this Mac") {
            people
            activity
        }
    }

    private var people: some View {
        let p = model.state?.people, n = p?.count ?? 0
        return SettingsRow(title: "Names of people you talk with",
                           sub: PrivacyTab.names(p),
                           error: model.fault(.people) ?? model.problem(.rememberPeople)) {
            SaveLabel(model: model, row: .people)
            if p?.state == "damaged" { PushButton("Show the folder") { model.showHistory() } }
            if n > 0 {
                PushButton("Show \(counted(n, "name"))") { model.showNames() }.disabled(!model.live)
                PushButton("Clear \(counted(n, "name"))…") { model.sheet = .clearNames(n) }.disabled(!model.live)
            }
            SettingSwitch(model: model, key: .rememberPeople, name: "Names of people you talk with")
        }
    }

    static func names(_ p: SettingsState.People?) -> String {
        if p?.state == "damaged" { return "Off. Robin can’t read its files in ~/Robin/history." }
        if let p, p.state == "off", p.count > 0 { return "Off. Names saved before stay on this Mac." }
        return "From Slack, Teams, WhatsApp and Messages. Never what was said."
    }

    private var activity: some View {
        let a = model.state?.activity
        let sub = switch a?.state {
        case "on": a.map { "\(counted($0.appSwitches, "app switch", "app switches")), \(counted($0.facts, "fact")) you accepted, \(counted($0.lessonConcepts, "lesson concept"))" } ?? ""
        case "keychain": "Off. Robin couldn’t get its key from the Keychain."
        case "damaged": "Off. Robin can’t read its file."
        case "off": "Off"
        default: "Unknown"
        }
        return SettingsRow(title: "Activity", sub: sub, error: model.fault(.activity)) {
            SaveLabel(model: model, row: .activity)
            if a?.state == "keychain" { PushButton("Try again") { model.restart(.robind) }.disabled(!model.live) }
            if a?.state == "damaged" { PushButton("Show \(model.fileName(.activity))") { model.show(.activity) } }
            if let a, a.state == "on" {
                PushButton("Erase activity…") { model.sheet = .eraseActivity(switches: a.appSwitches, facts: a.facts, concepts: a.lessonConcepts) }.disabled(!model.live)
            }
        }
    }
}
