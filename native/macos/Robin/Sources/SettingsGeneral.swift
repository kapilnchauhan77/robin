import SwiftUI

struct GeneralTab: View {
    @ObservedObject var model: SettingsModel
    @FocusState private var onMe: Bool

    var body: some View {
        SettingsGroup {
            speak
            voice
            voiceLanguage
            voiceAccuracy
            SpeechPauseRow(model: model)
        }
        SettingsGroup {
            KeyRow(model: model, key: .shortcut, row: .shortcut, title: "Open Robin with",
                   sub: "Opens the command bar where you type. Press it again to close.")
            KeyRow(model: model, key: .talkKey, row: .talkKey, title: "Hold to talk", sub: "Hold these keys and talk. Robin needs no name.")
            login
            quiet
        }
        agents
        about
    }

    // MARK: speech

    private var speak: some View {
        let silent = model.state?.lessonsSilent == true
        return SettingsRow(title: "Speak answers aloud", sub: silent ? "Lessons and job news stay silent, because teach.md says voice: off." : "",
                           error: model.fault(.speak) ?? model.problem(.speakAnswers)) {
            SaveLabel(model: model, row: .speak)
            if silent { PushButton("Show teach.md") { model.showTeach() } }
            SettingSwitch(model: model, key: .speakAnswers, name: "Speak answers aloud")
        }
    }

    private var voice: some View {
        let id: String? = if case .text(let t) = model.value(.voice) { t } else { nil }
        let known = model.voices.first { $0.id == id }
        let gone = id != nil && known == nil && !model.voices.isEmpty
        var choices: [(value: String?, title: String)] = [(nil, "Best installed")] + model.voices.map { ($0.id, $0.name) }
        if gone, let id { choices.append((id, VoiceOption.gone(id))) }
        return SettingsRow(title: "Voice", sub: gone ? "Not installed any more, using \(model.bestVoice)" : "",
                           error: model.fault(.voice) ?? model.problem(.voice)) {
            SaveLabel(model: model, row: .voice)
            PopUp(name: "Voice", shown: id.map { known?.name ?? VoiceOption.gone($0) } ?? "Best installed", picked: id, choices: choices) { v in
                model.set(.voice, v.map { .text($0) } ?? .null)
            }
            .disabled(!model.live)
            PushButton("Play sample") { model.playSample() }
        }
    }

    /// Sibling: the Voice row above (the same SettingsRow, SaveLabel, PopUp and PushButton). The words under it are the states of
    /// PK8 5.5.
    private var voiceLanguage: some View {
        let lang = model.language
        let choices = lang.choices
        let shown = lang.shown
        let title = choices.first { $0.value == shown }?.title ?? shown.map(VoiceLanguageController.localeName) ?? "English (your region)"
        let sub: String
        switch lang.row {
        case .ready: sub = lang.spokenLanguage == "en" ? "" : "Robin\u{2019}s own texts stay in English. Drawing, lessons and jobs by voice need English."
        case .starting(let n): sub = "Starting the \(n) speech model\u{2026}"
        case .needsModel(let n): sub = "Needs Apple\u{2019}s \(n) speech model. Apple doesn\u{2019}t show its size."
        case .downloading(let n, let pct): sub = pct.map { "Downloading\u{2026} \($0)%" } ?? "Loading the \(n) speech model\u{2026}"
        case .failed(let n): sub = "Apple\u{2019}s \(n) speech model could not be loaded."
        case .unavailable(let n): sub = "On-device speech for \(n) is unavailable."
        case .note(let t): sub = t
        }
        let status = [sub.isEmpty ? nil : sub, lang.fallbackDescription].compactMap { $0 }.joined(separator: " ")
        return SettingsRow(title: "Voice language", sub: status, error: model.fault(.voiceLanguage) ?? model.problem(.voiceLanguage)) {
            SaveLabel(model: model, row: .voiceLanguage)
            switch lang.row {
            case .needsModel: PushButton("Download") { lang.download() }.disabled(!model.voiceLanguageEditable)
            case .downloading: PushButton("Cancel") { lang.cancel() }
            case .failed, .unavailable:
                PushButton("Try again") { lang.retry() }.disabled(!model.voiceLanguageEditable)
                PushButton("Use English") { lang.useEnglish() }.disabled(!model.voiceLanguageEditable)
            case .ready, .starting, .note: EmptyView()
            }
            PopUp(name: "Voice language", shown: title, picked: shown, choices: choices) { lang.pick($0) }
                .disabled(!model.voiceLanguageEditable)
        }
    }

    private var voiceAccuracy: some View {
        let on = model.text(.voiceAccuracy) == "best"
        return SettingsRow(title: "Refine spoken text", sub: model.voiceAccuracyCaption,
                           error: model.fault(.voiceAccuracy) ?? model.problem(.voiceAccuracy)) {
            SaveLabel(model: model, row: .voiceAccuracy)
            SwitchControl("Refine spoken text", on) { model.selectVoiceAccuracy($0) }
                .disabled(!model.canSelectVoiceAccuracy(!on))
        }
    }

    // MARK: login and quiet hours

    private var login: some View {
        SettingsRow(title: "Open at login", error: model.fault(.login)) {
            SaveLabel(model: model, row: .login)
            if model.login == .needsApproval { PushButton("Approve in System Settings") { model.openLoginSettings() } }
            SwitchControl("Open at login", model.login == .on) { model.setOpenAtLogin($0) }
        }
    }

    private var quiet: some View {
        SettingsRow(title: "Quiet hours", sub: "Robin offers nothing unasked. It still answers you.", error: model.fault(.quiet)) {
            SaveLabel(model: model, row: .quiet)
            switch model.quiet {
            case .unknown: StateLabel(.off, "Unknown")
            case .ranges(let n): byHand("\(n) ranges in rules.md")
            case .unread(let n): byHand("\(counted(n, "line")) Robin can’t follow")
            case .off: SwitchControl("Quiet hours", false) { model.setQuiet(on: $0) }.disabled(!model.live)
            case .on(let a, let b):
                time("Quiet hours start", a, not: b) { model.setQuiet(from: $0, to: b) }
                Text("to").font(.body).foregroundStyle(Look.quiet)
                time("Quiet hours end", b, not: a) { model.setQuiet(from: a, to: $0) }
                SwitchControl("Quiet hours", true) { model.setQuiet(on: $0) }.disabled(!model.live)
            }
        }
    }

    @ViewBuilder private func byHand(_ words: String) -> some View {
        Text(words).font(.body).foregroundStyle(Look.quiet)
        PushButton("Show rules.md") { model.show(.quiet) }
    }

    /// Every half hour, and the time that is set. Not the other end of the range: that would be no time or the whole day.
    private func time(_ name: String, _ now: Int, not other: Int, pick: @escaping (Int) -> Void) -> some View {
        let m = now % 1440
        let all = Set(stride(from: 0, to: 1440, by: 30)).union([m]).subtracting([other % 1440]).sorted()
        return PopUp(name: name, shown: clock(m), picked: m, choices: all.map { ($0, clock($0)) }, pick: pick).disabled(!model.live)
    }

    // MARK: agents

    private var agents: some View {
        let blocked = model.agents?.canInstall == false
        return SettingsGroup(title: "Coding agent alerts",
                             foot: (blocked ? "Move Robin to Applications first. " : "") + "Robin says when a session waits for you or finishes. Adds a hook to that app’s settings file.") {
            agent("Claude Code", .claudeCode, blocked)
            agent("Codex", .codexAlerts, blocked)
        }
    }

    private func agent(_ name: String, _ row: RowID, _ blocked: Bool) -> some View {
        let state = model.alerts(row)
        return SettingsRow(title: name, sub: state == "unreadable" ? "Robin can’t read its settings file" : "", error: model.fault(row)) {
            SaveLabel(model: model, row: row)
            if model.agentsChanged.contains(row) { Text("Applies to new sessions").font(.body).foregroundStyle(Look.quiet) }
            if state == nil { StateLabel(.off, "Unknown") }
            if state == "unreadable" { PushButton("Show \(model.fileName(row))") { model.show(row) } }
            // Taking the hook out works from any folder.
            SwitchControl(name, model.alertsOn(row)) { model.setAlerts(row, $0) }
                .disabled(blocked && !model.alertsOn(row) || state == nil || state == "unreadable")
        }
    }

    // MARK: about you

    private var about: some View {
        SettingsGroup(title: "About you") {
            VStack(spacing: 7) {
                TextEditor(text: Binding(get: { model.meText }, set: { model.editMe($0) }))
                    .font(.body)
                    .lineSpacing(2)
                    .foregroundStyle(Look.text)
                    .scrollContentBackground(.hidden)
                    .padding(.horizontal, 4)
                    .padding(.vertical, 7)
                    .frame(height: 86)
                    .focused($onMe)
                    .fieldPlate(focused: onMe)
                    .disabled(!model.meLoaded || model.meProblem == .unreadable)
                    .accessibilityLabel("About you")
                RowLayout {
                    SmallText(model.meUnread > 0
                        ? "Robin reads the first \(model.meLimit / 1024) KB. The last \(counted(model.meUnread, "byte is", "bytes are")) not read."
                        : "Goes to Codex or Claude with your requests.")
                        .frame(maxWidth: .infinity, alignment: .leading)
                    HStack(spacing: 8) { aboutState }
                }
                .frame(minHeight: 24)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
        }
    }

    @ViewBuilder private var aboutState: some View {
        switch model.meProblem {
        case .changed:
            ErrorText(SettingsModel.changedText)
            PushButton("Use the file") { model.useFile() }
            PushButton("Keep mine") { model.keepMine() }
        case .unreadable:
            ErrorText("Robin can’t read me.md.")
            PushButton("Show me.md") { model.show(.me) }
        case nil:
            if let why = model.fault(.me) { ErrorText(why) }
            SaveLabel(model: model, row: .me)
        }
    }
}

/// The switch of one key of settings.json.
struct SettingSwitch: View {
    @ObservedObject var model: SettingsModel
    var key: SettingKey
    var name: String
    var body: some View { SwitchControl(name, model.isOn(key)) { model.set(key, .bool($0)) }.disabled(!model.live) }
}
