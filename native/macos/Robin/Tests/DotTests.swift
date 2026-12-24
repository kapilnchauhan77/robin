import AppKit

// Work that leaves the Mac. No script runs: a Mail of the tests answers.

extension Tests {
    static func dotTests() {
        aDraftIsSentOnce()
    }

    // MARK: mail

    static func aDraftIsSentOnce() {
        typealias Answer = Result<NSAppleEventDescriptor, SkillScriptError>
        var sends = 0, composed: Int32 = 40
        var answer: (String) -> Answer? = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        var late: [@MainActor (Answer) -> Void] = []
        let mail = Skills.mail
        defer { Skills.mail = mail }
        Skills.mail = { _, handler, _, notAllowed, done in
            guard handler == "sendDraft" else { composed += 1; return done(.success(NSAppleEventDescriptor(int32: composed))) }
            sends += 1
            if let a = answer(notAllowed) { done(a) } else { late.append(done) }
        }
        func draft() -> Int {
            var id = 0
            Skills.run("mail.compose", ["to": ["dana@example.com"], "subject": "Dinner", "body": "At eight?"]) { _, _, d in id = (d as? [String: Any])?["id"] as? Int ?? 0 }
            return id
        }
        func send(_ id: Int) -> (ok: Bool, error: String?)? {
            var r: (ok: Bool, error: String?)?
            Skills.run("mail.send_draft", ["id": id]) { ok, e, _ in r = (ok, e) }
            return r
        }

        // Mail took the message and did not answer in time.
        answer = { _ in .failure(.init(message: appSilent)) }
        var id = draft()
        check(send(id)?.error == appSilent, "nobody knows whether it went")
        answer = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        let again = send(id)
        check(sends == 1 && again?.ok == false, "a second try does not send it again: \(sends) sent")
        check(again?.error?.contains("may already have been sent") == true, "and says why: \(again?.error ?? "")")
        check(send(draft())?.ok == true && sends == 2, "the next draft goes out")

        // The same draft asked for twice while Mail still works on the first.
        id = draft()
        answer = { _ in nil }
        check(send(id) == nil && send(id)?.ok == false && sends == 3, "one send for two requests at once")
        late.first?(.success(NSAppleEventDescriptor(string: "sent")))

        // macOS did not let Robin near Mail: nothing went, and it can go once the user allows it.
        id = draft()
        answer = { .failure(.init(message: $0)) }
        check(send(id)?.ok == false, "not allowed")
        answer = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        check(send(id)?.ok == true && send(id)?.ok == false && sends == 5, "sent once after the user allowed it")
        check(send(9999)?.error == "that draft was not composed by Robin in this run", "a draft of someone else")
        // Mail was quit and gives the number of a sent draft to a new one.
        composed = Int32(id) - 1
        check(draft() == id && send(id)?.ok == true && sends == 6, "a new draft with an old number goes out")
    }
}
