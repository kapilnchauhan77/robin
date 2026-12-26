import SwiftUI

// The "Providers" group of Status, after the AI rows, and the sheet of one provider. The rows follow the AI rows of Status (name, state,
// one button, `SettingsStatus.swift` aiRow) and the sheet follows `SheetView`: a title, a sentence, fields, and buttons at
// the foot, with Esc for the way out. What a click does is in `ProviderSetup`.

struct ProvidersGroup: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        let rows = Self.rows(model.state)
        if !rows.isEmpty {
            SettingsGroup(title: "Providers", foot: "Robin asks a provider only after you allow its address here.") {
                ForEach(rows, id: \.id) { row($0) }
            }
        }
    }

    /// An older robind sends none, and a robind that has not read the Keychain yet sends an empty list: no rows, no group.
    /// An id that is not in Robin's table is never shown.
    static func rows(_ s: SettingsState?) -> [SettingsState.Provider] {
        (s?.providers ?? []).filter { ProviderRules.info($0.id) != nil }
    }

    private func row(_ p: SettingsState.Provider) -> some View {
        guard let info = ProviderRules.info(p.id) else { return AnyView(EmptyView()) }
        let s = ProviderRules.rowState(p.state)
        let button = Self.buttonTitle(p)
        let sub: String = switch p.place {
        case "this_mac": "On this Mac."
        case "network": "On your network."
        default: ""
        }
        return AnyView(SettingsRow(title: info.name, sub: sub, spoken: "\(info.name), \(s.text)") {
            StateLabel(s.kind, s.text)
            PushButton(button) { model.providerSetup.open(p.id) }
                .disabled(!model.live)
                .accessibilityLabel("\(button) for \(info.name)")
        })
    }

    static func buttonTitle(_ p: SettingsState.Provider) -> String {
        switch p.state {
        case "no_key": "Add key"
        case "bad_key": "Change key"
        case "not_approved": p.origin == nil ? "Set up" : "Review"
        default: "Edit"
        }
    }
}

struct ProviderSheet: View {
    @ObservedObject var setup: ProviderSetup
    var id: String
    private enum Field { case address, key, model }
    @FocusState private var focus: Field?

    var body: some View {
        let info = setup.info
        VStack(alignment: .leading, spacing: 5) {
            Text(info?.name ?? "").font(.body.weight(.bold)).accessibilityAddTraits(.isHeader)
            consent
            if info?.ownAddress == true { addressField }
            if let origin = setup.destination, !origin.tls, origin.place == .network { networkSwitch }
            if info?.keyless == false { keyField }
            modelField
            imagesRow
            asking
            message
            buttons
        }
        .disabled(setup.id != id)
        .onAppear { focus = info?.ownAddress == true && setup.draft.address.isEmpty ? .address : nil }
        .onDisappear { setup.closed() }
    }

    // MARK: what is sent

    @ViewBuilder private var consent: some View {
        if let origin = setup.destination {
            Text(ProviderRules.consent(origin)).font(.callout).fixedSize(horizontal: false, vertical: true)
        } else if setup.info?.ownAddress == true {
            Text("Enter the address of the server. Robin then says where your screen would go.").font(.callout).fixedSize(horizontal: false, vertical: true)
        }
        if setup.state?.tested == false { SmallText("Not tested yet by Robin’s makers.", widest: .infinity) }
    }

    // MARK: fields

    private func labeled<Content: View>(_ title: String, @ViewBuilder _ content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title).font(.subheadline).foregroundStyle(Look.quiet)
            content()
        }
        .padding(.top, 6)
    }

    private func plate(_ field: Field, @ViewBuilder _ content: () -> some View) -> some View {
        content()
            .textFieldStyle(.plain)
            .font(.body)
            .foregroundStyle(Look.text)
            .focused($focus, equals: field)
            .padding(.horizontal, 8)
            .frame(height: 24)
            .fieldPlate(focused: focus == field)
            .disabled(setup.busy)
    }

    private var addressField: some View {
        labeled("Address") {
            plate(.address) {
                TextField("Address", text: $setup.draft.address, prompt: Text(setup.info?.base ?? "https://"))
                    .labelsHidden()
                    .autocorrectionDisabled()
                    .onSubmit { setup.save() }
            }
            .accessibilityLabel("Address")
            if setup.draft.address.trimmingCharacters(in: .whitespaces).isEmpty == false, let why = setup.addressProblem, let name = setup.info?.name {
                ErrorText(ProviderRules.text(why, name: name))
            }
        }
    }

    private var networkSwitch: some View {
        HStack(spacing: 8) {
            Text("Others on this network can read your screen").font(.callout).frame(maxWidth: .infinity, alignment: .leading)
            SwitchControl("Others on this network can read your screen", setup.draft.network) { setup.draft.network = $0 }.disabled(setup.busy)
        }
        .padding(.top, 6)
    }

    @ViewBuilder private var keyField: some View {
        if let origin = setup.destination, !origin.tls {
            SmallText("A key is never sent over plain http.", widest: .infinity).padding(.top, 6)
        } else {
            labeled("Key") {
                plate(.key) {
                    SecureField("Key", text: $setup.draft.key, prompt: Text(setup.keySaved ? "Saved in your Keychain. Paste to replace it." : "Paste the key"))
                        .labelsHidden()
                        .onSubmit { setup.save() }
                }
                .accessibilityLabel("Key")
            }
        }
    }

    private var modelField: some View {
        labeled("Model") {
            plate(.model) {
                TextField("Model", text: $setup.draft.model, prompt: Text(setup.info?.model.isEmpty == false ? setup.info?.model ?? "" : "Name of the model"))
                    .labelsHidden()
                    .autocorrectionDisabled()
                    .onSubmit { setup.save() }
            }
            .accessibilityLabel("Model")
        }
    }

    private var imagesRow: some View {
        let choices: [(value: String, title: String)] = [("auto", "Automatic"), ("on", "On"), ("off", "Off")]
        return HStack(spacing: 8) {
            Text("Send pictures of the screen").font(.callout).frame(maxWidth: .infinity, alignment: .leading)
            PopUp(name: "Send pictures of the screen", shown: choices.first { $0.value == setup.draft.images }?.title ?? "Automatic",
                  picked: setup.draft.images, choices: choices) { setup.draft.images = $0 }
                .disabled(setup.busy)
        }
        .padding(.top, 6)
    }

    // MARK: list and test

    private var asking: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                if !setup.listed.isEmpty {
                    MenuButton(name: "Models", value: nil) {
                        ForEach(setup.listed, id: \.self) { m in Button(m) { setup.pick(model: m) } }
                    }
                    .disabled(setup.busy)
                }
                PushButton("List models") { setup.listModels() }.disabled(!setup.canAsk)
                PushButton("Test") { setup.test() }.disabled(!setup.canAsk)
                Spacer(minLength: 0)
            }
            if setup.live, !setup.canAsk, !setup.busy {
                SmallText(setup.dirty ? "Save your changes before you test or list models." : "Save first, to allow this address.", widest: .infinity)
            }
        }
        .padding(.top, 8)
    }

    // MARK: what happened

    @ViewBuilder private var message: some View {
        Group {
            switch setup.note {
            case .busy(let t): BusyLabel(text: t)
            case .saved(let confirmed, let kept):
                if confirmed { StateLabel(.ok, "Saved") } else { StateLabel(.limited, "Saved, but Robin hasn’t confirmed that it uses it") }
                if kept { ErrorText("The key for the old address is still in your Keychain.") }
            case .removed: StateLabel(.ok, "Removed. Robin sends nothing to this address now.")
            case .worked(let ms): StateLabel(.ok, "It answered" + (ms.map { String(format: " in %.1f s", $0 / 1000) } ?? ""))
            case .listed(let n): StateLabel(.ok, n == 0 ? "It listed no models" : "\(counted(n, "model")). Pick one, then save.")
            case .code(let code, let ask):
                ErrorText(ProviderRules.sentence(code, name: setup.info?.name ?? "this provider", host: setup.host))
                next(code, ask)
            case .noAnswer(let ask):
                ErrorText("Robin didn’t hear back, so it doesn’t know whether this worked.")
                PushButton("Try again") { again(ask) }
            case .stale: SmallText("The settings changed while Robin waited, so it dropped the answer. Ask again if you still want it.", widest: .infinity)
            case .failed(let why): ErrorText(why)
            case nil: EmptyView()
            }
        }
        .padding(.top, 6)
    }

    @ViewBuilder private func next(_ code: String, _ ask: ProviderNote.Ask) -> some View {
        switch ProviderRules.next(code) {
        case .key: PushButton(code == "no_key" ? "Add key" : "Change key") { focus = .key }
        case .again: PushButton("Try again") { again(ask) }
        case .model: PushButton("Pick a model") { setup.listModels() }.disabled(!setup.canAsk)
        case .review, nil: EmptyView()
        }
    }

    private func again(_ ask: ProviderNote.Ask) { if ask == .test { setup.test() } else { setup.listModels() } }

    // MARK: buttons

    private var buttons: some View {
        HStack(spacing: 8) {
            if setup.approved {
                PushButton(setup.keySaved ? "Remove key" : "Stop allowing") { setup.removeKey() }.disabled(setup.busy || !setup.live)
            }
            Spacer(minLength: 0)
            PushButton(setup.dirty ? "Cancel" : "Done") { setup.dismiss() }
            PushButton("Save", accent: true) { setup.save() }.disabled(setup.busy || !setup.live).keyboardShortcut(.defaultAction)
        }
        .padding(.top, 9)
    }
}
