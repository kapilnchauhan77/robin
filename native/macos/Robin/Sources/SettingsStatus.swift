import AppKit
import SwiftUI

struct StatusTab: View {
    @ObservedObject var model: SettingsModel
    @FocusState private var onHeadline: Bool

    var body: some View {
        headline
        hearing
        permissions
        ai
        ProvidersGroup(model: model)
        DotGroup(model: model, setup: model.statusSetup)
        working
        connectors
        phrases
    }

    // MARK: headline

    private var headline: some View {
        let h = model.headline
        return SettingsGroup {
            HStack(spacing: 10) {
                Image(nsImage: NSApp.applicationIconImage).resizable().frame(width: 44, height: 44).padding(-2).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 1) {
                    Text(h.title).font(.title2.weight(.semibold)).foregroundStyle(Look.text).accessibilityAddTraits(.isHeader)
                    if !h.line.isEmpty { Text(h.line).font(.body).foregroundStyle(Look.quiet) }
                }
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: 8) {
                    if let b = h.button {
                        // A button takes the keyboard only with "Keyboard navigation" on in System Settings, and never Return.
                        PushButton(b.title, accent: true) { model.perform(b.act) }
                            .accessibilityHint(b.act == .tryBar ? "Puts “\(model.tryWords ?? "")” in the bar. Nothing is sent." : "")
                            .focusable(false)
                            .focusable(interactions: .edit)
                            .focusEffectDisabled()
                            .focusRing(onHeadline)
                            .onKeyPress(keys: [.return, .space], phases: .down) { _ in model.perform(b.act); return .handled }
                            .focused($onHeadline)
                            .onAppear { if model.focusHeadline { onHeadline = true } }
                    }
                    Text("Listen").font(.body).foregroundStyle(Look.quiet).accessibilityHidden(true)
                    SwitchControl("Listen", model.permissions.mic == .allowed && !model.paused) { model.setPaused(!$0) }
                        .disabled(model.permissions.mic != .allowed || model.stopped)
                }
                .fixedSize()
            }
            .padding(12)
        }
    }

    // MARK: hearing

    private var hearing: some View {
        let p = model.permissions
        return SettingsGroup(title: "Hearing") {
            SettingsRow(title: "Microphone", sub: p.mic == .allowed ? p.micName : "Speech becomes text on this Mac") {
                switch p.mic {
                case .allowed:
                    LevelMeter(level: model.level)
                    PushButton("Change in System Settings") { model.openSoundInput() }
                case .notAsked: StateLabel(.off, "Not asked yet")
                case .denied: StateLabel(.bad, "Blocked")
                }
            }
            if let permission = model.legacySpeechPermission {
                LegacySpeechPermissionRow(permission: permission) { model.openPrivacy("SpeechRecognition") }
            }
            if model.canHear {
                SettingsRow(title: "Last heard") {
                    Text(model.lastHeard.map { "“\($0)”" } ?? "Nothing yet. Say “Robin, what can you do?”")
                        .font(.body)
                        .foregroundStyle(model.lastHeard == nil ? Look.quiet : Look.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.trailing)
                        .help(model.lastHeard ?? "")
                }
            }
        }
    }

    // MARK: permissions

    private var permissions: some View {
        let p = model.permissions, asked = model.screenAsked && !p.screen
        return SettingsGroup(title: "Permissions") {
            SettingsRow(title: "Screen Recording",
                        sub: asked ? "Off. If you turned it on, restart Robin." : "Lets Robin see the screen when you ask about it") {
                if p.screen { StateLabel(.ok, "Allowed") } else if asked {
                    PushButton("Open System Settings") { model.openPrivacy("ScreenCapture") }
                    PushButton("Restart Robin") { model.restart(.app) }
                } else {
                    PushButton("Allow Screen Recording") { model.allowScreen() }
                }
            }
            SettingsRow(title: "Accessibility", sub: "Lets Robin click, type and read notifications") {
                if p.accessibility { StateLabel(.ok, "Allowed") } else { PushButton("Allow Accessibility") { model.requestAccessibility() } }
            }
            if p.calendarDenied { blocked("Calendar", "Calendars") }
            if p.mailDenied { blocked("Mail", "Automation") }
        }
    }

    private func blocked(_ name: String, _ pane: String) -> some View {
        SettingsRow(title: name) {
            StateLabel(.off, "Blocked")
            PushButton("Open System Settings") { model.openPrivacy(pane) }.accessibilityLabel("Open System Settings for \(name)")
        }
    }

    // MARK: AI

    private var ai: some View {
        SettingsGroup(title: "AI that answers", foot: aiFoot) {
            ForEach(AIName.allCases, id: \.self) { a in
                aiRow(a)
                ProgramRow(model: model, setup: model.statusSetup, ai: a)
            }
        }
    }

    private var aiFoot: String {
        // Set for robind, which this app starts with its own environment.
        let handsOnCodex = ProcessInfo.processInfo.environment["ROBIN_HANDS_BRAIN"]?.trimmingCharacters(in: .whitespaces).lowercased() == "codex"
        return model.state?.whoAnswers(handsOnCodex: handsOnCodex) ?? ""
    }

    private func aiRow(_ a: AIName) -> some View {
        let picked = model.picked == a, switching = model.switching == a
        let known = model.stopped ? nil : model.state?.state(of: a)
        let answers = model.state?.answering == a && model.state?.picked != a
        let words = known?.text(answeringForOther: answers) ?? (model.stopped ? "Unknown" : "Checking…")
        var sub = "", error: String?
        if picked && model.brainFixed { sub = "Fixed by ROBIN_BRAIN, which Robin was started with" }
        if picked && !switching { error = model.brainFault }
        return HStack(spacing: 0) {
            RadioControl(name: a.title, on: picked) { model.pick(a) }
                .disabled(!model.live || model.brainFixed)
                .padding(.leading, 12)
                .padding(.trailing, -2)
            SettingsRow(title: a.title, sub: sub, error: error ?? model.signInProblem[a], spoken: "\(a.title), \(picked ? "picked, " : "")\(words)") {
                if switching { BusyLabel(text: "Switching…") } else {
                    if picked { SaveLabel(model: model, row: .brain) }
                    if picked, model.didNotRestart != nil { PushButton("Restart Robin") { model.restart(.app) } }
                    aiState(known, words)
                    // The headline has this button already.
                    if model.live, let b = known?.button(a), b.act != model.headline.button?.act { PushButton(b.title) { model.perform(b.act) } }
                }
            }
        }
    }

    @ViewBuilder private func aiState(_ s: AIState?, _ words: String) -> some View {
        switch s {
        case .ready: StateLabel(.ok, words)
        case .limit, .offline: StateLabel(.limited, words)
        case .failed, .outOfSync, .apiKey: StateLabel(.bad, words)
        case .signingIn: StateLabel(.wait, words)
        case .checking: BusyLabel(text: words)
        case .notInstalled, .signedOut, .unknown: StateLabel(.off, words)
        case nil: if model.stopped { StateLabel(.off, words) } else { BusyLabel(text: words) }
        }
    }

    // MARK: work and connectors

    @ViewBuilder private var working: some View {
        if let jobs = model.state?.work.jobs, !jobs.isEmpty, !model.stopped {
            SettingsGroup(title: "Working now") {
                ForEach(Array(jobs.enumerated()), id: \.offset) { _, j in
                    SettingsRow(title: j.label) {
                        if let left = minutes(j.etaMs) { Text("about \(left) min left").font(.body).foregroundStyle(Look.quiet) }
                    }
                }
            }
        }
    }

    /// nil: robind has no guess, or its guess is over.
    private func minutes(_ eta: Double?) -> Int? {
        eta.map { Int($0 / 60_000) - model.nowMinute }.flatMap { $0 > 0 ? $0 : nil }
    }

    @ViewBuilder private var connectors: some View {
        if let c = model.state?.connectors, c.state != "missing" {
            SettingsGroup(title: "Connectors") {
                ForEach(c.servers, id: \.name) { s in
                    SettingsRow(title: s.name) {
                        switch s.state {
                        case "ok": StateLabel(.ok, counted(s.tools, "tool"))
                        case "failed": StateLabel(.bad, "Didn’t start")
                        default: StateLabel(.off, "Starts when needed")
                        }
                    }
                }
                if model.state?.restartNeeded.contains("connectors") == true {
                    SettingsRow(title: "mcp.json changed.", dim: true) {
                        PushButton("Reload connectors") { model.restart(.robind) }.disabled(!model.live)
                    }
                }
                let broken = c.state != "ok"
                SettingsRow(title: broken ? "Robin can’t read mcp.json" : c.skipped > 0 ? "\(counted(c.skipped, "entry has", "entries have")) no command" : "",
                            dim: !broken, spoken: "mcp.json") {
                    PushButton("Open mcp.json") { model.openConnectors() }
                }
            }
        }
    }

    // MARK: phrases

    @ViewBuilder private var phrases: some View {
        let p = model.permissions
        // In another language: the words of its table, which are the ones robind takes without a model.
        if let t = model.language.sayingTongue {
            SettingsGroup(title: "Say this") {
                ForEach(t.sayThis(), id: \.self) { SettingsRow(title: "\u{201C}\($0)\u{201D}", dim: !model.canHear, low: true) }
                shortcut
            }
        } else {
            SettingsGroup(title: "Say this, in English") {
                phrase("open Calculator")
                phrase("where is the search box?", p.screen ? nil : "Needs Screen Recording")
                phrase("make a new note that says milk", p.accessibility ? nil : "Needs Accessibility")
                phrase("what’s on my calendar today?", p.calendarDenied ? "Needs Calendar" : nil)
                phrase("what can you do?")
                shortcut
            }
        }
    }

    /// The way in that needs no voice. Where there is none, there is nothing to teach.
    @ViewBuilder private var shortcut: some View {
        if let line = model.shortcutLine { SettingsRow(title: line, low: true) }
    }

    /// While Robin can't hear, no phrase works and the headline says why.
    private func phrase(_ words: String, _ needs: String? = nil) -> some View {
        SettingsRow(title: "“Robin, \(words)”", dim: needs != nil || !model.canHear, low: true) {
            if let needs, model.canHear { Text(needs).font(.subheadline).foregroundStyle(Look.quiet) }
        }
    }
}

private struct LegacySpeechPermissionRow: View {
    @ObservedObject var permission: LegacySpeechPermission
    let openSettings: () -> Void

    var body: some View {
        SettingsRow(title: "Speech Recognition", sub: detail) {
            if permission.pending {
                PushButton("Cancel") { permission.cancel() }
            } else if permission.status == .denied || permission.status == .restricted {
                PushButton("Open System Settings") { openSettings() }
                PushButton("Check again") { permission.allow() }
            } else {
                PushButton(permission.enabled ? "Check again" : "Allow Speech Recognition") { permission.allow() }
                    .disabled(permission.waitingForSystem)
            }
        }
    }

    private var detail: String {
        if permission.pending { return "Waiting for macOS. You can still type." }
        if permission.waitingForSystem { return "Canceled in Robin. Dismiss the macOS prompt to try again." }
        if permission.enabled { return "Robin uses on-device speech when available." }
        return "Allow on-device speech here, or type in the bar."
    }
}
