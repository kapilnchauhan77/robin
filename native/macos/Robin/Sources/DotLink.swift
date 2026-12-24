import Foundation

/// Puts a text into the message box of the user's dot (`dot_draft`), and says what became of it (`dot_drafted`).
@MainActor
final class DotLink {
    enum Problem: String { case noApp = "no_app", notOpenAI = "not_openai", refused, typing }
    private let send: ([String: Any]) -> Void

    init(send: @escaping ([String: Any]) -> Void) { self.send = send }

    /// This version opens no link. robind hears it at once, as for a Mac without the ChatGPT app, and does not wait.
    func draft(_ d: DotDraft) { answer(d.ref, .noApp) }

    /// `problem` nil: macOS opened the link, nothing more.
    func answer(_ ref: String, _ problem: Problem?) {
        var m: [String: Any] = ["type": "dot_drafted", "ref": ref, "ok": problem == nil]
        if let problem { m["code"] = problem.rawValue }
        send(m)
    }
}
