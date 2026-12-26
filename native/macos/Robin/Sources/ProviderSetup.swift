import Combine
import Foundation

// What happens in the sheet of one provider: the form, the Keychain item that is the user's consent, settings.json, and the
// answers of robind. No window here, and no log line: nothing in this file prints a key, an address or a model name.

/// The form of the sheet. `key` is only what the user typed now: a saved key is never read back.
struct ProviderDraft: Equatable, Sendable {
    var address = "", model = "", images = "auto", key = ""
    /// "Others on this network can read your screen": plain http to another machine on the network, without a key.
    var network = false
}

/// What the sheet says about its last action.
enum ProviderNote: Equatable {
    case busy(String)
    /// `confirmed`: robind says it has read the file. `oldKeyKept`: the item of the old address could not be deleted.
    case saved(confirmed: Bool, oldKeyKept: Bool)
    case removed
    /// The test worked: the time to the first word.
    case worked(firstMs: Double?)
    case listed(Int)
    /// A code of robind, and what the sheet asked when it came.
    case code(String, Ask)
    /// No answer: it is not known whether it worked.
    case noAnswer(Ask)
    /// The settings changed while Robin waited, so the answer was not used.
    case stale
    case failed(String)

    enum Ask: Equatable, Sendable { case test, models }
}

@MainActor
final class ProviderSetup: ObservableObject {
    enum Phase: Equatable { case idle, saving, removing, listing, testing }

    private weak var model: SettingsModel?
    /// Writes the items. A test puts a fake in its place.
    var keychain: ProviderKeychain = SecurityKeychain()

    /// The provider whose sheet is open.
    @Published private(set) var id: String?
    @Published var draft = ProviderDraft() { didSet { draftChanged(from: oldValue) } }
    @Published private(set) var phase = Phase.idle
    @Published private(set) var note: ProviderNote?
    /// The models robind listed, for the pop-up.
    @Published private(set) var listed: [String] = []
    /// Bumped by everything that gives an answer on its way another meaning: another provider, another address, another
    /// model, the sheet closing.
    private var epoch = 0

    init(model: SettingsModel) { self.model = model }

    // MARK: what the window knows

    var info: ProviderInfo? { id.flatMap(ProviderRules.info) }
    /// robind's word on this provider now.
    var state: SettingsState.Provider? { id.flatMap { id in model?.state?.providers?.first { $0.id == id } } }
    var live: Bool { model?.live ?? false }
    var busy: Bool { phase != .idle }

    /// What settings.json says, as the form shows it.
    var baseline: ProviderDraft {
        var d = ProviderDraft()
        if let id, case .object(let all)? = model?.value(.providers), case .object(let e)? = all[id] {
            if info?.ownAddress == true, case .text(let a)? = e["base_url"] { d.address = a }
            if case .text(let m)? = e["model"] { d.model = m }
            if case .text(let i)? = e["images"], ["auto", "on", "off"].contains(i) { d.images = i }
        }
        if let s = state, s.approved, s.place == "network", s.origin?.hasPrefix("http://") == true { d.network = true }
        return d
    }

    /// The form differs from the file, or holds a key that is not saved.
    var dirty: Bool {
        var d = draft
        d.key = ""
        d.address = d.address.trimmingCharacters(in: .whitespacesAndNewlines)
        d.model = d.model.trimmingCharacters(in: .whitespacesAndNewlines)
        return !draft.key.isEmpty || d != baseline
    }

    /// The form as a plan, or what is wrong with it.
    var plan: Result<ProviderRules.Plan, ProviderRules.Refusal> {
        guard let id else { return .failure(.unknownProvider) }
        return ProviderRules.plan(id: id, address: draft.address, model: draft.model, images: draft.images, key: draft.key, network: draft.network)
    }

    /// Where the form sends to, whatever else is wrong with it. nil: no usable address.
    var destination: ProviderOrigin? {
        guard let id, case .success(let p) = ProviderRules.plan(id: id, address: draft.address, model: "", images: "auto", key: "", network: true) else { return nil }
        return p.origin
    }

    /// What is wrong with the address alone.
    var addressProblem: ProviderRules.Refusal? {
        guard let id, case .failure(let r) = ProviderRules.plan(id: id, address: draft.address, model: "", images: "auto", key: "", network: true) else { return nil }
        return r
    }

    /// The Keychain holds a key for the address in use.
    var keySaved: Bool { state?.hasKey == true }

    /// The host of the address in use, for the words of a code.
    var host: String? { state?.origin.flatMap(ProviderOrigin.parse).map { $0.host.contains(":") ? "[\($0.host)]" : $0.host } }

    /// Cancel and Done.
    func dismiss() { model?.sheet = nil }

    /// The Keychain holds an item for the address in use.
    var approved: Bool { state?.approved == true }

    /// A test or a list can be asked: what is saved is what is shown, and its address is allowed.
    var canAsk: Bool {
        guard live, phase == .idle, !dirty, let s = state, s.approved else { return false }
        return s.state != "no_key" && s.state != "not_approved"
    }

    /// The model a test asks: the one saved, or the provider's own.
    var testModel: String? {
        let m = baseline.model
        if !m.isEmpty { return m }
        guard let i = info, !i.model.isEmpty else { return nil }
        return i.model
    }

    // MARK: open and close

    func open(_ id: String) {
        guard let model, ProviderRules.info(id) != nil, model.state?.providers?.contains(where: { $0.id == id }) == true else { return }
        epoch += 1
        self.id = id
        phase = .idle
        note = nil
        listed = []
        draft = baseline
        model.sheet = .provider(id)
    }

    /// The sheet went away, by Done, Esc or a click outside.
    func closed() {
        epoch += 1
        id = nil
        phase = .idle
        note = nil
        listed = []
        draft = ProviderDraft()
    }

    private func draftChanged(from old: ProviderDraft) {
        guard old.address != draft.address || old.model != draft.model || old.images != draft.images || old.network != draft.network else { return }
        epoch += 1
        note = nil
        if old.address != draft.address || old.network != draft.network { listed = [] }
        if phase == .listing || phase == .testing { phase = .idle }
    }

    // MARK: what an answer belongs to

    private struct Token: Equatable {
        var epoch: Int, link: Int
        var origin: String?, approved: Bool, address: String, model: String
    }

    private func token() -> Token {
        let b = baseline
        return Token(epoch: epoch, link: model?.link ?? 0, origin: state?.origin, approved: approved, address: b.address, model: b.model)
    }

    /// The answer is still about what is on screen. When the sheet or the form moved on, it says nothing. When only
    /// the connection or the saved settings moved on, it says so.
    private func accept(_ t: Token) -> Bool {
        guard epoch == t.epoch else { return false }
        phase = .idle
        guard t == token() else { note = .stale; return false }
        return true
    }

    // MARK: save

    private enum Saved {
        case done(confirmed: Bool, oldKeyKept: Bool)
        case keychain
        case file(SettingsModel.ProviderWrite, keyKept: Bool, rollbackFailed: Bool)
    }

    /// Writes the Keychain item when there is something to write, then the entry in settings.json, then tells robind.
    func save() {
        guard let id, let info, let model, phase == .idle, live else { return }
        let plan: ProviderRules.Plan
        switch self.plan {
        case .failure(let r): return note = .failed(ProviderRules.text(r, name: info.name))
        case .success(let p): plan = p
        }
        let st = state
        let sameAccount = st?.approved == true && st?.origin == plan.origin.canonical
        let kept = sameAccount && (st?.hasKey == true || !info.needsKey)
        // The value of the item to write. nil: the item that is there says what the user agreed to.
        let value: String?
        if let key = plan.key { value = key }
        // The item of a machine on the network says `network`, which a plain consent does not: written again each time.
        else if plan.networkConsent { value = ProviderRules.networkValue }
        else if kept { value = nil }
        else if info.needsKey { return note = .failed(ProviderRules.text(.needsKey, name: info.name)) }
        else { value = ProviderRules.consentValue }
        let old = st?.approved == true ? st?.origin.flatMap(ProviderOrigin.parse).map { ProviderRules.account(id, $0) } : nil
        phase = .saving
        note = .busy("Saving…")
        let mine = epoch
        Task {
            let result = await perform(id, plan, write: value, old: old, in: model)
            guard epoch == mine else { return }
            phase = .idle
            switch result {
            case .done(let confirmed, let oldKeyKept):
                draft.key = ""
                note = .saved(confirmed: confirmed, oldKeyKept: oldKeyKept)
            case .keychain:
                note = .failed("Robin couldn’t save to your Keychain, so nothing changed.")
            case .file(let wrote, let keyKept, let rollbackFailed):
                note = .failed(Self.fileFailure(wrote, keyKept: keyKept, rollbackFailed: rollbackFailed))
            }
        }
    }

    private static func fileFailure(_ w: SettingsModel.ProviderWrite, keyKept: Bool, rollbackFailed: Bool) -> String {
        let why = switch w {
        case .cannotRead: "Robin can’t read settings.json."
        case .notProviders: "The providers in settings.json are not in a form Robin can change."
        default: "Robin can’t write to settings.json."
        }
        if rollbackFailed { return "Not saved. \(why) The key for the new address is still in your Keychain." }
        return keyKept ? "The new key is in your Keychain, but the rest was not saved. \(why)" : "Not saved. \(why) Nothing changed."
    }

    /// Everything of a save that is bound to what the user approved when pressing the button: it uses `plan` and never
    /// the form.
    private func perform(_ id: String, _ plan: ProviderRules.Plan, write value: String?, old: String?, in model: SettingsModel) async -> Saved {
        let account = plan.account
        if let value {
            do { try await keys { try $0.put(account: account, value: value) } } catch { return .keychain }
        }
        var set = ["images": plan.images], remove: [String] = []
        if let m = plan.model { set["model"] = m } else { remove.append("model") }
        // A built-in has a fixed address: a `base_url` that an editor left in its entry is taken out with this save.
        if plan.info.ownAddress, let b = plan.baseURL { set["base_url"] = b } else { remove.append("base_url") }
        let wrote = await model.writeProvider(id, set: set, remove: remove)
        guard case .saved(let confirmed) = wrote else {
            // The old provider stays as it was. An item written for a new address is taken back.
            var failed = false
            if value != nil, account != old {
                do { try await keys { try $0.remove(account: account) } } catch { failed = true }
            }
            if value != nil { model.providerKeyChanged(id) }
            return .file(wrote, keyKept: value != nil && account == old, rollbackFailed: failed)
        }
        var oldKeyKept = false
        var changed = value != nil
        if let old, old != account {
            do { try await keys { try $0.remove(account: old) }; changed = true } catch { oldKeyKept = true }
        }
        if changed { model.providerKeyChanged(id) }
        return .done(confirmed: confirmed, oldKeyKept: oldKeyKept)
    }

    private func keys<T: Sendable>(_ work: @escaping @Sendable (ProviderKeychain) throws -> T) async throws -> T {
        let k = keychain
        return try await Task.detached { try work(k) }.value
    }

    // MARK: remove the key

    /// Deletes the item of the address in use, and with it the consent.
    func removeKey() {
        guard let id, let model, phase == .idle, live, approved, let origin = state?.origin.flatMap(ProviderOrigin.parse) else { return }
        let account = ProviderRules.account(id, origin)
        phase = .removing
        note = .busy("Removing…")
        let mine = epoch
        Task {
            let result: Result<Void, Error>
            do { try await keys { try $0.remove(account: account) }; result = .success(()) } catch { result = .failure(error) }
            if case .success = result { model.providerKeyChanged(id) }
            guard epoch == mine else { return }
            phase = .idle
            switch result {
            case .success:
                draft.key = ""
                draft.network = false
                note = .removed
            case .failure: note = .failed("Robin couldn’t remove it from your Keychain. It is still allowed.")
            }
        }
    }

    // MARK: test and list

    /// Asks the model one small question. Only on the button.
    func test() { ask(.test) }
    /// Lists the models of the provider. Only on the button.
    func listModels() { ask(.models) }

    private func ask(_ what: ProviderNote.Ask) {
        guard let id, let info, let model, canAsk else { return }
        let name = testModel
        if what == .test && name == nil { return note = .failed(ProviderRules.text(.needsModel, name: info.name)) }
        let t = token()
        phase = what == .test ? .testing : .listing
        note = .busy(what == .test ? "Asking \(info.name)…" : "Asking \(info.name) for its models…")
        Task {
            let d: ProviderDone?
            if what == .test, let name { d = await model.testProvider(id, model: name) } else { d = await model.providerModels(id) }
            guard accept(t) else { return }
            guard let d else { return note = .noAnswer(what) }
            if d.ok {
                if what == .test { note = .worked(firstMs: d.firstMs) } else {
                    listed = Array(d.models.filter(ProviderRules.modelOK).prefix(100))
                    note = .listed(listed.count)
                }
            } else {
                note = .code(d.code ?? "", what)
            }
        }
    }

    func pick(model name: String) { draft.model = name }
}
