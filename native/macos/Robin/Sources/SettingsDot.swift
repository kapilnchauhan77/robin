import SwiftUI

// The rows of the Status tab that `StatusSetup` drives: the path of an AI's program, which sits under that AI's row (the
// rows of `SettingsStatus.swift` aiRow), and "Your dot". Built from the rows, labels and buttons of the other tabs. All the
// rules are in `StatusSetup`.

/// A one-line text field in the plate of the other fields (`ProviderSheet.plate`).
struct PlateField: View {
    var name: String
    @Binding var text: String
    var prompt: String
    var width: CGFloat = 240
    var onSubmit: () -> Void = {}
    @FocusState private var focused: Bool

    var body: some View {
        TextField(name, text: $text, prompt: Text(prompt))
            .labelsHidden()
            .textFieldStyle(.plain)
            .font(.body)
            .foregroundStyle(Look.text)
            .autocorrectionDisabled()
            .focused($focused)
            .onSubmit(onSubmit)
            .padding(.horizontal, 8)
            .frame(width: width, height: 24)
            .fieldPlate(focused: focused)
            .accessibilityLabel(name)
    }
}

/// "Claude program" and "Codex program": a path, Save and Clear.
struct ProgramRow: View {
    @ObservedObject var model: SettingsModel
    @ObservedObject var setup: StatusSetup
    var ai: AIName

    var body: some View {
        let state = setup.program(ai), name = "\(ai.title) program"
        return SettingsRow(title: name, sub: sub(state), error: setup.programError(ai), low: true, spoken: name) {
            switch setup.programNote[ai] {
            case .busy: BusyLabel(text: "Saving…")
            case .saved: StateLabel(.ok, "Saved")
            case .cleared: StateLabel(.ok, "Cleared")
            default: EmptyView()
            }
            PlateField(name: name, text: Binding(get: { setup.text(ai) }, set: { setup.programDraft[ai] = $0 }),
                       prompt: "Found by itself", onSubmit: { setup.saveProgram(ai) })
                .disabled(!setup.canEdit(ai))
                .opacity(setup.canEdit(ai) ? 1 : 0.5)
            PushButton("Save") { setup.saveProgram(ai) }
                .disabled(!setup.canEdit(ai) || !setup.dirty(ai))
                .accessibilityLabel("Save \(name)")
            PushButton("Clear") { setup.clearProgram(ai) }
                .disabled(!setup.canEdit(ai) || !hasValue(state))
                .accessibilityLabel("Clear \(name)")
        }
    }

    private func hasValue(_ s: ProgramState) -> Bool {
        switch s {
        case .set, .refused: true
        case .auto, .fixed, .unreported: !(setup.programDraft[ai] ?? "").isEmpty
        }
    }

    private func sub(_ s: ProgramState) -> String {
        if model.offline || model.stopped { return "Robin is not running, so a path can’t be saved." }
        switch s {
        case .unreported: return "This version of Robin’s helper takes no path. Restart Robin to set one."
        case .fixed(let v): return "Set by \(v), which Robin was started with"
        case .set: return "Robin runs this program."
        case .refused: return ""
        case .auto: return "Robin looks for \(ai.title) by itself."
        }
    }
}

/// "Your dot": where a request for the user's dot goes, "Try it", and the day the user said that it worked. It never says
/// "connected": Robin cannot see the dot.
struct DotGroup: View {
    @ObservedObject var model: SettingsModel
    @ObservedObject var setup: StatusSetup

    var body: some View {
        // Nothing for a robind that does not send the dot's keys: nothing here could be shown or confirmed.
        if setup.supported {
            SettingsGroup(title: "Your dot", foot: "Robin can’t see your dot. It only shows when you said that your text arrived.") {
                channel
                if setup.shown == .email { emailForm }
                if let r = attempt { r }
            }
        }
    }

    // MARK: the channel

    private var channel: some View {
        let note: String = switch setup.shown {
        case .link: "Puts your request in your dot’s message box in the ChatGPT app. You press Return there."
        case .email: "Robin shows an email to your dot as a card. Nothing is sent until you click Send email on it."
        case .off: "Robin hands nothing to your dot. A request for it goes to Codex, which can only read and answer."
        }
        let sub = [note, confirmation].filter { !$0.isEmpty }.joined(separator: " ")
        return SettingsRow(title: "Your dot", sub: sub, error: saveError, spoken: "Your dot, \(setup.shown.title)") {
            switch setup.saveNote {
            case .busy: BusyLabel(text: "Saving…")
            case .saved: StateLabel(.ok, "Saved")
            case .unconfirmed: StateLabel(.limited, "Saved, but Robin hasn’t confirmed it")
            default: EmptyView()
            }
            PopUp(name: "Your dot", shown: setup.shown.title, picked: setup.shown, choices: DotChoice.allCases.map { ($0, $0.title) }) { setup.choose($0) }
                .disabled(!setup.canChange)
            if setup.saved == .link, setup.shown == .link {
                PushButton("Try it") { setup.tryIt() }.disabled(!setup.canTry)
            }
            if setup.saved == .email, setup.shown == .email {
                PushButton("Send a test email") { setup.testEmail() }.disabled(!setup.canTestEmail || setup.attempt == .emailAsked)
            }
        }
    }

    /// Only the user's word. Nothing else in this window sets it.
    private var confirmation: String {
        guard setup.shown != .off else { return "" }
        return setup.confirmedOn.map { "You confirmed this on \($0)." } ?? "Not confirmed yet."
    }

    private var saveError: String? {
        switch setup.saveNote {
        case .failed(let why): why
        case .problem(.daemonRefused): "Robin didn’t accept these addresses, so nothing changed."
        default: nil
        }
    }

    // MARK: email

    private var emailForm: some View {
        SettingsRow(title: "Send from", sub: accountsText, error: emailError, low: true) {
            PlateField(name: "Your dot’s address", text: $setup.address, prompt: "Your dot’s address", width: 190, onSubmit: { setup.saveEmail() })
                .disabled(!setup.canChange)
            from
            PushButton("Find my Mail accounts") { setup.lookUpAccounts() }.disabled(!setup.canChange || setup.accountsNote == .busy)
            if setup.accountsNote == .notAllowed { PushButton("Open System Settings") { model.openPrivacy("Automation") } }
            if setup.saved != .email || setup.emailDirty || setup.editingEmail {
                PushButton("Cancel") { setup.cancelEmail() }.disabled(!setup.canChange)
            }
            PushButton("Save", accent: true) { setup.saveEmail() }.disabled(!setup.canChange || !setup.emailDirty)
        }
    }

    @ViewBuilder private var from: some View {
        let list = setup.accounts ?? []
        if list.isEmpty {
            Text(setup.from.isEmpty ? "No account picked" : setup.from).font(.body).foregroundStyle(Look.quiet).lineLimit(1)
        } else {
            PopUp(name: "Send from", shown: setup.from.isEmpty ? "Pick an account" : setup.from, picked: setup.from, choices: list.map { ($0, $0) }) { setup.from = $0 }
                .disabled(!setup.canChange)
        }
    }

    private var accountsText: String {
        switch setup.accountsNote {
        case .busy: "Asking Mail…"
        case .found(let n): "Mail has \(counted(n, "account")) Robin can use."
        case .empty: "Mail has no account with an address Robin can use."
        case .notRunning: "Open Mail first. Robin never starts it."
        case .notAllowed: "Robin isn’t allowed to control Mail."
        case .ignored: "Your rules tell Robin to ignore Mail."
        case .noAnswer: "Mail didn’t answer."
        case nil: "Robin asks Mail for its account addresses only when you press Find my Mail accounts."
        }
    }

    private var emailError: String? {
        guard case .problem(let p)? = setup.saveNote else { return nil }
        switch p {
        case .address: return "Type the address of your dot."
        case .from: return "Pick the Mail account Robin sends from."
        case .notInMail: return "Mail has no account with that address."
        case .notYetLooked: return "Press Find my Mail accounts, then pick one."
        case .daemonRefused: return nil
        }
    }

    // MARK: Try it and the test email

    private var attempt: SettingsRow<AnyView>? {
        let quote = "“\(StatusSetup.hello)”"
        switch setup.attempt {
        case .none: return nil
        case .opening: return SettingsRow(title: "", low: true) { AnyView(BusyLabel(text: "Opening ChatGPT…")) }
        case .asking(let ref):
            return SettingsRow(title: "Is \(quote) in your dot’s message box?", sub: "Robin can’t see ChatGPT. Press Return there only if you want to send it.", low: true) {
                AnyView(HStack(spacing: 8) {
                    PushButton("It’s there", accent: true) { setup.confirmThere(ref) }.disabled(setup.saveNote == .busy)
                    PushButton("It isn’t") { setup.notThere() }
                })
            }
        case .failed(let p):
            let why: String = switch p {
            case .noApp: "Robin can’t find the ChatGPT app, so nothing opened."
            case .notOpenAI: "The ChatGPT app on this Mac isn’t signed by OpenAI, so Robin didn’t open it."
            case .refused: "macOS didn’t open the link."
            case .typing: "You were typing, so Robin didn’t open ChatGPT. Press Try it again."
            }
            return SettingsRow(title: "", error: why, low: true) { AnyView(EmptyView()) }
        case .notThere:
            return SettingsRow(title: "", sub: "Then it didn’t arrive. ChatGPT drops the text when the account has no dot yet.", low: true) { AnyView(EmptyView()) }
        case .emailAsked:
            return SettingsRow(title: "Robin showed the card of a test email.", sub: "Nothing is sent until you click Send email on it. A reply from your dot shows up as a card and confirms nothing.", low: true) {
                AnyView(PushButton("My dot answered") { setup.confirmAnswered() }.disabled(setup.saveNote == .busy))
            }
        }
    }
}
