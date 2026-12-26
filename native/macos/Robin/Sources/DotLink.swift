import AppKit
import Security

/// Puts a text into the message box of the user's dot (`dot_draft`), and says what became of it (`dot_drafted`). The dot
/// lives in the ChatGPT app, and a link is the only way in. The user presses Return there. Robin never does.
@MainActor
final class DotLink {
    enum Problem: String, Error { case noApp = "no_app", notOpenAI = "not_openai", refused, typing }

    /// What this needs of the Mac. Tests put their own in its place: none of them may open a link or an app.
    struct Mac: Sendable {
        /// The ChatGPT app.
        var app: @MainActor @Sendable () -> URL? = { NSWorkspace.shared.urlForApplication(withBundleIdentifier: DotLink.bundle) }
        /// It is signed by OpenAI.
        var genuine: @Sendable (URL) async -> Bool = DotLink.signedByOpenAI
        /// Seconds since the user pressed a key.
        var sinceKey: @MainActor @Sendable () -> TimeInterval = { CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: .keyDown) }
        /// Opens the link with that app, and says whether macOS did.
        var open: @MainActor @Sendable (URL, URL) async -> Bool = { link, app in
            await withCheckedContinuation { c in
                NSWorkspace.shared.open([link], withApplicationAt: app, configuration: .init()) { _, e in c.resume(returning: e == nil) }
            }
        }
        /// Brings that app to the front, and says whether macOS did.
        var front: @MainActor @Sendable (URL) async -> Bool = { app in
            await withCheckedContinuation { c in
                NSWorkspace.shared.openApplication(at: app, configuration: .init()) { _, e in c.resume(returning: e == nil) }
            }
        }
    }

    nonisolated static let bundle = "com.openai.codex"
    /// The team that signs OpenAI's apps.
    nonisolated private static let team = "2DC432GLL2"
    /// A key pressed this shortly before means that the user is typing: the next one would go to ChatGPT, where Return sends.
    private static let quiet: TimeInterval = 1
    /// robind forgets a request after a week.
    private static let keep = 500

    private let send: ([String: Any]) -> Void
    private let mac: Mac
    private let file: URL
    /// The drafts whose link was opened, oldest first. On disk before it opens, so none opens again after a restart.
    private var opened: [String]

    init(mac: Mac = Mac(), file: URL = supportDir().appendingPathComponent("dot-opened.json"), send: @escaping ([String: Any]) -> Void) {
        (self.mac, self.file, self.send) = (mac, file, send)
        opened = (try? JSONDecoder().decode([String].self, from: Data(contentsOf: file))) ?? []
    }

    func draft(_ d: DotDraft) { Task { await open(d) } }

    func open(_ d: DotDraft) async {
        if d.text.isEmpty { return await front(d.ref) }
        // Opened before, by this app or the one before it. Whether the text arrived then, nobody knows, and robind says
        // so when no answer comes.
        guard !opened.contains(d.ref) else { return log("dot \(d.ref) not opened again") }
        switch await ready(d.text) {
        case .failure(let p): return answer(d.ref, p)
        case .success(let (link, app)):
            guard !opened.contains(d.ref), remember(d.ref) else { return answer(d.ref, .refused) }
            answer(d.ref, await mac.open(link, app) ? nil : .refused)
        }
    }

    /// The checks before any link opens: a link that holds the whole text, the ChatGPT app, OpenAI's signature, and no key
    /// pressed in the last second.
    private func ready(_ text: String) async -> Result<(link: URL, app: URL), Problem> {
        guard let link = Self.link(text) else { return .failure(.refused) }
        guard let app = mac.app() else { return .failure(.noApp) }
        guard await mac.genuine(app) else { return .failure(.notOpenAI) }
        // Last, as the check of the signature takes a moment.
        guard mac.sinceKey() >= Self.quiet else { return .failure(.typing) }
        return .success((link, app))
    }

    /// The references of "Try it" in the settings window that opened a link. Only in memory: robind knows none of them, so
    /// nothing is answered to it and a new start of the app can open nothing again.
    private var tried: Set<String> = []

    /// "Try it": the user clicked, and `text` is the fixed hello. The same checks as a draft of robind, and one link for one
    /// `ref`. nil: macOS opened the link, nothing more.
    func tryOpen(_ text: String, ref: String) async -> Problem? {
        guard !text.isEmpty, !tried.contains(ref) else { return .refused }
        switch await ready(text) {
        case .failure(let p): log("dot try \(p.rawValue)"); return p
        case .success(let (link, app)):
            guard tried.insert(ref).inserted else { return .refused }
            let ok = await mac.open(link, app)
            log("dot try \(ok ? "opened" : "refused")")
            return ok ? nil : .refused
        }
    }

    /// No text: the user wants to look at ChatGPT. The same app as for a link, or none.
    private func front(_ ref: String) async {
        guard let app = mac.app() else { return answer(ref, .noApp) }
        guard await mac.genuine(app) else { return answer(ref, .notOpenAI) }
        answer(ref, await mac.front(app) ? nil : .refused)
    }

    /// `problem` nil: macOS opened the link, nothing more.
    func answer(_ ref: String, _ problem: Problem?) {
        log("dot \(ref) \(problem?.rawValue ?? "opened")")
        var m: [String: Any] = ["type": "dot_drafted", "ref": ref, "ok": problem == nil]
        if let problem { m["code"] = problem.rawValue }
        send(m)
    }

    private func remember(_ ref: String) -> Bool {
        let all = Array((opened + [ref]).suffix(Self.keep))
        do {
            try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try JSONEncoder().encode(all).write(to: file, options: .atomic)
        } catch { return false }
        opened = all
        return true
    }

    /// The whole text is one value of the link: no character in it can start another one, and a plus stays a plus.
    static func link(_ text: String) -> URL? {
        let plain = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
        return text.addingPercentEncoding(withAllowedCharacters: plain).flatMap { URL(string: "codex://dots?q=" + $0) }
    }

    /// Any app can claim a bundle id and a link. Only OpenAI's own gets the user's words. macOS checks the files of an
    /// app when it starts it, so this reads the signature alone.
    @concurrent nonisolated static func signedByOpenAI(_ app: URL) async -> Bool { signed(app, bundle, by: team) }

    nonisolated static func signed(_ app: URL, _ bundle: String, by team: String) -> Bool {
        var code: SecStaticCode?, rule: SecRequirement?
        let text = "anchor apple generic and identifier \"\(bundle)\" and certificate leaf[subject.OU] = \"\(team)\""
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(text as CFString, [], &rule) == errSecSuccess, let rule else { return false }
        return SecStaticCodeCheckValidity(code, SecCSFlags(rawValue: kSecCSBasicValidateOnly), rule) == errSecSuccess
    }
}
