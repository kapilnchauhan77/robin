import Combine
import Foundation

// What the Status tab sets up besides the providers: the path of the Claude and Codex programs, and "Your dot". No window
// here and no log line with a path, an address or a text. A path is never run, tried or opened: robind decides whether it
// can use it, and says so in `settings_state`. The dot is never said to be connected: Robin cannot see it. What is shown
// is the day the user said that their text arrived.

/// The rules the app holds before it writes. Where robind checks too (`settings.rs` `safe_program`, `mail_address`), the app
/// is never looser, and robind's word on the file is the one that counts.
enum StatusRules {
    /// The most characters of a path. The longest path macOS has is 1024 bytes.
    static let longestPath = 1024

    enum PathProblem: Equatable, Sendable { case notAbsolute, badCharacter, tooLong }

    /// nil: the text is a full path as far as it can be told without touching the disk. Whether it is a program that no
    /// other user can change is robind's to say.
    static func pathProblem(_ text: String) -> PathProblem? {
        guard text.hasPrefix("/") else { return .notAbsolute }
        guard text.utf8.count <= longestPath else { return .tooLong }
        if text.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) || CharacterSet.newlines.contains($0) }) { return .badCharacter }
        return nil
    }

    /// The same test as robind's `mail_address`: at most 254 characters, printable ASCII without `< > , ; : " ( ) [ ] \`,
    /// one `@`, a name, and a host with a dot and no empty part. A looser test here would write what robind refuses.
    static func mailAddress(_ s: String) -> Bool {
        let bad = Set("<>,;:\"()[]\\")
        guard s.utf8.count <= 254, s.unicodeScalars.allSatisfy({ $0.isASCII && $0.value > 32 && $0.value < 127 && !bad.contains(Character($0)) }) else { return false }
        let parts = s.split(separator: "@", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, !parts[1].contains("@"), parts[1].contains(".") else { return false }
        return parts[1].split(separator: ".", omittingEmptySubsequences: false).allSatisfy { !$0.isEmpty }
    }

    /// `2026-12-24` as the settings keep it, for the local day.
    static func day(_ date: Date, _ calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }

    /// "24 Dec", with the year when it is not this one. nil: not a day.
    static func shown(day text: String, now: Date = Date(), _ calendar: Calendar = .current) -> String? {
        let p = text.split(separator: "-").compactMap { Int($0) }
        guard p.count == 3, text.count == 10, let date = calendar.date(from: DateComponents(year: p[0], month: p[1], day: p[2])),
              calendar.dateComponents([.year, .month, .day], from: date) == DateComponents(year: p[0], month: p[1], day: p[2]) else { return nil }
        let names = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        let base = "\(p[2]) \(names[p[1] - 1])"
        return p[0] == calendar.component(.year, from: now) ? base : "\(base) \(p[0])"
    }
}

/// What a program row says.
enum ProgramState: Equatable, Sendable {
    /// An older robind does not send the key.
    case unreported
    /// This variable, which Robin was started with, wins over the file.
    case fixed(String)
    /// The file names this program, and robind uses it.
    case set(String)
    /// The file has a value that robind refuses. It looks for the program by itself instead.
    case refused
    /// Nothing is set: robind looks for the program by itself.
    case auto
}

/// What a program row says about its last action.
enum ProgramNote: Equatable, Sendable {
    case busy
    case saved
    case cleared
    case notAPath(StatusRules.PathProblem)
    /// robind read the file and refuses the value.
    case refused
    /// In the file, and robind has not said that it uses it.
    case unconfirmed
    case failed(String)
}

/// What "Try it" and the test email say.
enum DotAttempt: Equatable, Sendable {
    case none
    /// The link is opening, for this request.
    case opening(String)
    /// macOS opened the link for this request. Only the user can say what became of the text.
    case asking(String)
    case failed(DotLink.Problem)
    /// The user said that the text is not there.
    case notThere
    /// A test email was asked for: robind shows its card, and nothing is sent before the click there.
    case emailAsked
}

enum DotChoice: String, CaseIterable, Sendable {
    case link, email, off
    var title: String {
        switch self {
        case .link: "ChatGPT app"
        case .email: "Email"
        case .off: "Off"
        }
    }
}

/// What the email form says about the lookup of the accounts in Mail.
enum AccountsNote: Equatable, Sendable {
    case busy
    case found(Int)
    case empty
    case notRunning, notAllowed, ignored
    case noAnswer
}

enum DotSaveNote: Equatable, Sendable {
    case busy
    case saved
    case unconfirmed
    case problem(Problem)
    case failed(String)

    enum Problem: Error, Equatable, Sendable {
        case address, from, notInMail, notYetLooked, daemonRefused
    }
}

@MainActor
final class StatusSetup: ObservableObject {
    private weak var model: SettingsModel?
    /// The variables robind is started with. A test puts its own.
    var environment: () -> [String: String] = { ProcessInfo.processInfo.environment }
    var now: () -> Date = { Date() }

    // MARK: programs

    @Published var programDraft: [AIName: String] = [:]
    @Published private(set) var programNote: [AIName: ProgramNote] = [:]
    private var programTurn: [AIName: Int] = [:]

    // MARK: the dot

    /// The channel the form shows. Email is only shown until the user saves it: the file keeps its channel before that.
    @Published private(set) var editingEmail = false
    /// What the user typed in the form. nil: the form shows what the file has.
    @Published private var addressDraft: String?
    @Published private var fromDraft: String?
    var address: String {
        get { addressDraft ?? savedAddress }
        set { addressDraft = newValue }
    }
    var from: String {
        get { fromDraft ?? savedFrom }
        set { fromDraft = newValue }
    }
    @Published private(set) var accounts: [String]?
    @Published private(set) var accountsNote: AccountsNote?
    @Published private(set) var saveNote: DotSaveNote?
    @Published private(set) var attempt = DotAttempt.none
    private var lookup = 0

    init(model: SettingsModel) { self.model = model }

    private var live: Bool { model?.live ?? false }

    // MARK: programs

    static func key(_ a: AIName) -> SettingKey { a == .claude ? .claudePath : .codexPath }
    static func variable(_ a: AIName) -> String { a == .claude ? "ROBIN_CLAUDE" : "ROBIN_CODEX" }

    func program(_ a: AIName) -> ProgramState {
        let k = Self.key(a)
        guard let model, model.state?.reports(k) == true else { return .unreported }
        if environment()[Self.variable(a)]?.trimmingCharacters(in: .whitespaces).isEmpty == false { return .fixed(Self.variable(a)) }
        if model.state?.problem(k) != nil { return .refused }
        if case .text(let t) = model.state?.value(k) ?? .null { return .set(t) }
        return .auto
    }

    /// What the field holds: what the user typed, else what the file names.
    func text(_ a: AIName) -> String {
        if let d = programDraft[a] { return d }
        if case .set(let t) = program(a) { return t }
        return ""
    }

    /// The field can be edited and saved: robind is there and says what it does with it.
    func canEdit(_ a: AIName) -> Bool {
        guard live, programNote[a] != .busy else { return false }
        switch program(a) {
        case .unreported, .fixed: return false
        case .set, .refused, .auto: return true
        }
    }

    /// The field differs from the file.
    func dirty(_ a: AIName) -> Bool {
        guard let d = programDraft[a] else { return false }
        let saved: String = if case .set(let t) = program(a) { t } else { "" }
        return d.trimmingCharacters(in: .whitespacesAndNewlines) != saved
    }

    func saveProgram(_ a: AIName) {
        let typed = (programDraft[a] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard canEdit(a) else { return }
        if typed.isEmpty { return clearProgram(a) }
        if let why = StatusRules.pathProblem(typed) { return note(a, .notAPath(why)) }
        write(a, .text(typed))
    }

    /// Takes the key out of the file: robind finds the program by itself again.
    func clearProgram(_ a: AIName) {
        guard canEdit(a) else { return }
        programDraft[a] = ""
        write(a, nil)
    }

    private func write(_ a: AIName, _ path: SettingValue?) {
        guard let model else { return }
        let k = Self.key(a)
        let turn = bump(a)
        note(a, .busy, turn: turn)
        Task {
            // What the file has now, to put it back when robind refuses the new value: a path that works must not be lost
            // to one that does not.
            let before = await model.fileValue(k)
            let w = await model.writeKeys(set: path.map { [k: $0] } ?? [:], remove: path == nil ? [k] : [])
            guard programTurn[a] == turn else { return }
            switch w {
            case .cannotRead: note(a, .failed("Robin can’t read settings.json."), turn: turn)
            case .cannotWrite: note(a, .failed("Robin can’t write to settings.json."), turn: turn)
            case .saved(let confirmed):
                // The answer of robind to the reload is the one that says whether it can use the program.
                if let path {
                    if model.state?.problem(k) != nil {
                        let back = await model.writeKeys(set: before.map { [k: $0] } ?? [:], remove: before == nil ? [k] : [])
                        guard programTurn[a] == turn else { return }
                        note(a, back == .cannotRead || back == .cannotWrite ? .failed("Robin can’t use that program, and could not put the old setting back in settings.json.") : .refused, turn: turn)
                    }
                    else if !confirmed || model.state?.value(k) != path { note(a, .unconfirmed, turn: turn) }
                    else { programDraft[a] = nil; note(a, .saved, turn: turn) }
                } else {
                    if confirmed { programDraft[a] = nil; note(a, .cleared, turn: turn) } else { note(a, .unconfirmed, turn: turn) }
                }
            }
        }
    }

    private func bump(_ a: AIName) -> Int {
        let t = (programTurn[a] ?? 0) + 1
        programTurn[a] = t
        return t
    }

    private func note(_ a: AIName, _ n: ProgramNote, turn: Int? = nil) {
        if turn == nil { _ = bump(a) }
        programNote[a] = n
    }

    /// The field's sentence in red, if it has one.
    func programError(_ a: AIName) -> String? {
        let name = a.title
        switch programNote[a] {
        case .notAPath(.notAbsolute): return "Type the full path, starting with /."
        case .notAPath(.badCharacter): return "A path has no line break or control character."
        case .notAPath(.tooLong): return "That path is too long."
        case .refused: return "Robin can’t use that program. It must be a file you can run that nobody else can change. Robin looks for \(name) by itself instead."
        case .failed(let why): return why
        case .unconfirmed: return SettingsModel.unconfirmedText
        case .busy, .saved, .cleared, nil: break
        }
        // The file holds a value that robind refuses, and no click of this window is under way.
        if case .refused = program(a) { return "The path in settings.json is not one Robin can use. It looks for \(name) by itself instead." }
        return nil
    }

    // MARK: the dot: what is saved

    /// The channel robind uses. A file that says email without both addresses is refused by robind, and then it is `link`.
    var saved: DotChoice {
        if case .text(let t)? = model?.state.map({ $0.value(.dotChannel) }), let c = DotChoice(rawValue: t) { return c }
        return .link
    }
    var shown: DotChoice { editingEmail ? .email : saved }
    var savedAddress: String { model?.text(.dotAddress) ?? "" }
    var savedFrom: String { model?.text(.dotFrom) ?? "" }
    /// robind sends the dot's keys. An older one does not, and nothing here can be saved or confirmed.
    var supported: Bool { model?.state?.reports(.dotChannel) == true }
    /// The day the user said that their text arrived, as it is shown. nil: they have not said.
    var confirmedOn: String? {
        guard let t = model?.text(.dotConfirmed) else { return nil }
        return StatusRules.shown(day: t, now: now())
    }

    var canChange: Bool { live && supported && saveNote != .busy }

    /// The form of the email differs from the file.
    var emailDirty: Bool {
        address.trimmingCharacters(in: .whitespaces) != savedAddress || from.trimmingCharacters(in: .whitespaces) != savedFrom
    }

    /// What the destination is now. A request that was asked for another one never counts.
    private var destination: String { "\(saved.rawValue)|\(savedAddress)|\(savedFrom)" }
    private var attemptDestination = ""

    // MARK: the dot: choose

    func choose(_ c: DotChoice) {
        guard live, supported, c != shown else { return }
        saveNote = nil
        attempt = .none
        switch c {
        case .email:
            editingEmail = true
            (addressDraft, fromDraft) = (nil, nil)
        case .link, .off:
            editingEmail = false
            if c != saved { writeChannel(c) }
        }
    }

    /// Link and Off need nothing else. A new destination takes the confirmation of the old one away in the same write.
    private func writeChannel(_ c: DotChoice) {
        guard let model else { return }
        saveNote = .busy
        Task {
            let w = await model.writeKeys(set: [.dotChannel: .text(c.rawValue)], remove: [.dotConfirmed])
            finish(w, expect: { $0.saved == c })
        }
    }

    func cancelEmail() {
        (addressDraft, fromDraft) = (nil, nil)
        editingEmail = false
        saveNote = nil
        accountsNote = nil
    }

    // MARK: the dot: email

    /// Asks Mail for the addresses of its accounts. Only after the user's click, and only for this form: Robin never starts
    /// Mail, and nothing is read besides the addresses.
    func lookUpAccounts() {
        guard let model, live, accountsNote != .busy else { return }
        let ignored = (model.state?.rules.ignoreApps ?? []).contains { ["mail", "com.apple.mail"].contains($0.lowercased()) }
        if model.state?.rules.file.ok == false || ignored { accountsNote = .ignored; return }
        lookup += 1
        let turn = lookup
        accountsNote = .busy
        model.mailAccounts { [weak self] ok, error, data in
            guard let self, self.lookup == turn else { return }
            guard ok else {
                self.accountsNote = switch error {
                case "not_running": .notRunning
                case "not_allowed": .notAllowed
                case "ignored_app": .ignored
                default: .noAnswer
                }
                return
            }
            var seen = Set<String>()
            let list = ((data as? [String: Any])?["accounts"] as? [String] ?? []).filter { StatusRules.mailAddress($0) && seen.insert($0.lowercased()).inserted }
            self.accounts = list
            self.accountsNote = list.isEmpty ? .empty : .found(list.count)
            if self.from.isEmpty, list.count == 1 { self.from = list[0] }
        }
    }

    /// The form as it would be saved, or what is wrong with it. Nothing is written for a form that is wrong.
    func emailPlan() -> Result<(address: String, from: String), DotSaveNote.Problem> {
        let a = address.trimmingCharacters(in: .whitespaces), f = from.trimmingCharacters(in: .whitespaces)
        guard StatusRules.mailAddress(a) else { return .failure(.address) }
        guard StatusRules.mailAddress(f) else { return .failure(.from) }
        // The sender is an account that Mail has now, or the one that was checked when it was saved.
        if let accounts {
            guard accounts.contains(where: { $0.caseInsensitiveCompare(f) == .orderedSame }) else { return .failure(.notInMail) }
        } else if f != savedFrom || saved != .email {
            return .failure(.notYetLooked)
        }
        return .success((a, f))
    }

    func saveEmail() {
        guard let model, canChange else { return }
        switch emailPlan() {
        case .failure(let p): saveNote = .problem(p)
        case .success(let (a, f)):
            // Same destination as the file has: nothing changes, and the confirmation stays.
            if saved == .email, a == savedAddress, f == savedFrom { editingEmail = false; (addressDraft, fromDraft) = (nil, nil); saveNote = .saved; return }
            saveNote = .busy
            Task {
                let w = await model.writeKeys(set: [.dotAddress: .text(a), .dotFrom: .text(f), .dotChannel: .text("email")], remove: [.dotConfirmed])
                finish(w, expect: { $0.saved == .email && $0.savedAddress == a && $0.savedFrom == f })
            }
        }
    }

    /// What a write of the channel did, judged by what robind says after it has read the file.
    private func finish(_ w: SettingsModel.KeysWrite, expect: (StatusSetup) -> Bool) {
        attempt = .none
        switch w {
        case .cannotRead: saveNote = .failed("Robin can’t read settings.json.")
        case .cannotWrite: saveNote = .failed("Robin can’t write to settings.json.")
        case .saved(let confirmed):
            if !confirmed { saveNote = .unconfirmed }
            else if !expect(self) || model?.state?.problem(.dotChannel) != nil { saveNote = .problem(.daemonRefused) }
            else { saveNote = .saved; editingEmail = false; (addressDraft, fromDraft) = (nil, nil) }
        }
    }

    // MARK: the dot: try it

    static let hello = "Hello from Robin"

    /// "Try it" can be pressed: the file says the link, and the form holds no change.
    var canTry: Bool { live && supported && saved == .link && !editingEmail && !isOpening && saveNote != .busy }
    /// "Send a test email" can be pressed: the file has the email and both addresses, and the form holds no change.
    var canTestEmail: Bool { live && supported && saved == .email && !savedAddress.isEmpty && !savedFrom.isEmpty && !emailDirty && saveNote != .busy }

    /// The user's click. One link for one click: nothing opens it again, not a reconnect and not a restart.
    func tryIt() {
        guard let model, canTry else { return }
        let ref = Self.newRef()
        attempt = .opening(ref)
        attemptDestination = destination
        Task {
            let problem = await model.tryDot(ref, Self.hello)
            // Another click, another channel or a closed tab came meanwhile: this answer is about something else.
            guard attempt == .opening(ref), attemptDestination == destination else { return }
            attempt = problem.map { .failed($0) } ?? .asking(ref)
        }
    }

    private var isOpening: Bool { if case .opening = attempt { true } else { false } }

    /// "It's there": the user's word, and only for the request whose link macOS opened.
    func confirmThere(_ ref: String) {
        guard case .asking(let r) = attempt, r == ref, attemptDestination == destination else { return }
        confirm()
    }

    func notThere() {
        guard case .asking = attempt else { return }
        attempt = .notThere
    }

    /// "Send a test email": asks robind for the card of a test email. Nothing is sent before the user's click on that card.
    func testEmail() {
        guard let model, canTestEmail, attempt != .emailAsked else { return }
        attemptDestination = destination
        attempt = .emailAsked
        model.send(["type": "dot_test"])
    }

    /// "My dot answered": the user's word, and only after a test email was asked for this address and sender.
    func confirmAnswered() {
        guard attempt == .emailAsked, attemptDestination == destination else { return }
        confirm()
    }

    private func confirm() {
        guard let model else { return }
        let day = StatusRules.day(now())
        saveNote = .busy
        Task {
            let w = await model.writeKeys(set: [.dotConfirmed: .text(day)])
            switch w {
            case .cannotRead: saveNote = .failed("Robin can’t read settings.json.")
            case .cannotWrite: saveNote = .failed("Robin can’t write to settings.json.")
            case .saved(let ok):
                saveNote = ok ? .saved : .unconfirmed
                if ok { attempt = .none }
            }
        }
    }

    private static func newRef() -> String {
        let letters = Array("23456789ABCDEFGHJKLMNPQRSTUVWXYZ")
        return "T-" + String((0..<6).map { _ in letters.randomElement() ?? "X" })
    }

    // MARK: leaving

    /// The tab closed. What waits for an answer is dropped, and nothing is asked again when it opens.
    func leave() {
        lookup += 1
        if accountsNote == .busy { accountsNote = nil }
        attempt = .none
        saveNote = nil
        editingEmail = false
        (addressDraft, fromDraft) = (nil, nil)
        programDraft = [:]
        programNote = [:]
        for a in AIName.allCases { programTurn[a] = (programTurn[a] ?? 0) + 1 }
    }
}
