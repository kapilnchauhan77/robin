import AppKit

// Work that leaves the Mac: the mail skill and the link to the user's dot. No app is opened and no script runs: a Mail
// and an opener of the tests answer.

extension Tests {
    static func dotTests() {
        aDraftIsSentOnce()
        onlyTheDotMayAskMailToSendItsMessage()
        theDotsEmailGoesOnceAndNeverStartsMail()
        aReplyIsReturnedWithoutWhatItQuotes()
        aLinkOpensOnce()
        noLinkOpensWhen()
        theLinkHoldsTheWholeText()
        onlyOpenAIsAppGetsTheWords()
        withoutATextTheSameAppComesToTheFront()
        noPartOfARequestIsCut()
    }

    // MARK: dot

    /// A Mac with ChatGPT on it that notes what was opened.
    @MainActor final class FakeMac {
        var app: URL? = URL(fileURLWithPath: "/Applications/ChatGPT.app"), genuine = true, sinceKey = 60.0, opens = true
        private(set) var links: [URL] = [], fronts: [URL] = []
        /// The file of opened drafts, as the opener found it.
        private(set) var onDisk: String?
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("robin-dot-\(UUID().uuidString)/dot-opened.json")
        var sent: [[String: Any]] = []

        /// The app after a start.
        func link(at other: URL? = nil) -> DotLink {
            let ok = genuine
            return DotLink(mac: .init(app: { self.app }, genuine: { _ in ok }, sinceKey: { self.sinceKey }, open: { link, app in
                Tests.check(app == self.app, "with that app, whatever else claims the link")
                self.links.append(link)
                self.onDisk = try? String(contentsOf: self.file, encoding: .utf8)
                return self.opens
            }, front: { self.fronts.append($0); return self.opens }), file: other ?? file) { self.sent.append($0) }
        }

        func draft(_ l: DotLink, _ ref: String = "R-7K2Q", text: String = "book a table") {
            guard let d = DotDraft(["ref": ref, "text": text]) else { return Tests.check(false, "a draft") }
            var done = false
            Task { await l.open(d); done = true }
            let end = Date().addingTimeInterval(20)
            while !done && Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.005)) }
            Tests.check(done, "the draft is dealt with")
        }
    }

    static func aLinkOpensOnce() {
        let mac = FakeMac()
        let l = mac.link()
        mac.draft(l)
        check(mac.links.map(\.absoluteString) == ["codex://dots?q=book%20a%20table"], "the link: \(mac.links)")
        check(mac.onDisk?.contains("R-7K2Q") == true, "it was noted before it opened")
        check(same(mac.sent.last, ["type": "dot_drafted", "ref": "R-7K2Q", "ok": true]), "robind hears it")
        mac.draft(l)
        mac.draft(mac.link())
        check(mac.links.count == 1 && mac.sent.count == 1, "not a second time, also after a restart of the app")
        mac.draft(l, "R-2222")
        check(mac.links.count == 2, "the next request opens")
    }

    static func noLinkOpensWhen() {
        func code(_ change: (FakeMac) -> Void, at file: URL? = nil) -> (String?, Int, FakeMac) {
            let mac = FakeMac()
            change(mac)
            mac.draft(mac.link(at: file))
            return (mac.sent.last?["code"] as? String, mac.links.count, mac)
        }
        check(code { $0.app = nil }.0 == "no_app", "no ChatGPT")
        let other = code { $0.genuine = false }
        check(other.0 == "not_openai" && other.1 == 0, "another app that calls itself ChatGPT gets nothing")
        let full = code({ _ in }, at: URL(fileURLWithPath: "/dev/null/x.json"))
        check(full.0 == "refused" && full.1 == 0, "a link that cannot be noted would open again after a restart")
        check(code { $0.opens = false }.0 == "refused", "macOS did not open it")
        let (typing, links, mac) = code { $0.sinceKey = 0.4 }
        check(typing == "typing" && links == 0, "the user is typing")
        mac.sinceKey = 5
        mac.draft(mac.link())
        check(mac.links.count == 1, "after the click on the card the same draft opens")
    }

    static func theLinkHoldsTheWholeText() {
        let text = "1 + 1 = 2 & so on?\n#later \u{201c}caf\u{e9}\u{201d} 100%\n\nReply in this thread. [R-7K2Q]"
        let u = DotLink.link(text)
        let parts = u.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }
        check(parts?.scheme == "codex" && parts?.host == "dots" && parts?.fragment == nil, "\(u?.absoluteString ?? "none")")
        check(parts?.queryItems?.count == 1 && parts?.queryItems?.first?.value == text && u?.absoluteString.contains("+") == false, "one value, and a plus is no space")
    }

    static func onlyOpenAIsAppGetsTheWords() {
        // Any app of macOS: signed by Apple, not by a team.
        let app = URL(fileURLWithPath: "/System/Applications/Calculator.app")
        check(!DotLink.signed(app, "com.apple.calculator", by: "2DC432GLL2"), "the right name is not enough")
        check(!DotLink.signed(URL(fileURLWithPath: "/nowhere.app"), DotLink.bundle, by: "2DC432GLL2"), "nor is nothing")
        // Only on a Mac that has the app: its signature is what the check expects.
        let gpt = URL(fileURLWithPath: "/Applications/ChatGPT.app")
        if Bundle(url: gpt)?.bundleIdentifier == DotLink.bundle {
            check(DotLink.signed(gpt, DotLink.bundle, by: "2DC432GLL2"), "OpenAI's own app passes")
            check(!DotLink.signed(gpt, DotLink.bundle, by: "AAAAAAAAAA"), "another team does not")
        }
    }

    static func withoutATextTheSameAppComesToTheFront() {
        let mac = FakeMac()
        // Wherever it is stored and whatever its file is called.
        let app = URL(fileURLWithPath: "/Volumes/Other/Renamed.app")
        mac.app = app
        // The user just clicked a button of Robin's: a key before that does not matter.
        mac.sinceKey = 0.1
        mac.draft(mac.link(), "chat1", text: "")
        check(mac.fronts == [app] && mac.links.isEmpty && same(mac.sent.last, ["type": "dot_drafted", "ref": "chat1", "ok": true]), "to the front, and no link: \(mac.sent)")
        mac.genuine = false
        mac.draft(mac.link(), "chat2", text: "")
        check(mac.fronts.count == 1 && mac.sent.last?["code"] as? String == "not_openai", "another app called ChatGPT stays where it is")
        mac.app = nil
        mac.draft(mac.link(), "chat3", text: "")
        check(mac.fronts.count == 1 && mac.sent.last?["code"] as? String == "no_app", "robind opens the page then")
    }

    /// The cards robind makes of long requests (`a_long_request_can_be_read_to_its_end_before_it_leaves` in dot.rs).
    static func noPartOfARequestIsCut() {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../crates/robind/tests/fixtures/dot_cards.json")
        let all = (try? JSONSerialization.jsonObject(with: Data(contentsOf: url))) as? [[String: Any]] ?? []
        let cards = all.flatMap { $0["cards"] as? [String] ?? [] }
        check(all.count == 6 && cards.count > 12, "the fixture: \(cards.count) cards")
        func height(_ text: String) -> CGFloat {
            let card = Card(panel: HiddenPanel(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true))
            card.show(text, ttlMs: 60_000, error: false)
            return card.panel.frame.height
        }
        // A card this high may have been cut.
        let most = height(String(repeating: "line\n", count: 40))
        for c in cards { check(height(c) < most, "cut: \(c.prefix(60))") }
        check(height((all.first?["words"] as? String) ?? "") == most, "on one card it would be")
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
    static func onlyTheDotMayAskMailToSendItsMessage() {
        let (mail, running) = (Skills.mail, Skills.mailRunning)
        defer { Skills.mail = mail; Skills.mailRunning = running }
        let rig = HandsRig()
        var calls = 0
        Skills.mailRunning = { true }
        Skills.mail = { _, _, _, _, finish in
            calls += 1
            finish(.success(NSAppleEventDescriptor(string: "sent")))
        }
        let action: [String: Any] = ["kind": "skill", "name": "mail.dot_send",
                                     "args": ["ref": "R-8GU2", "to": "dot@example.com", "from": "me@example.com", "body": "Check the draft."]]
        let ordinary = rig.act(action, expect: nil)
        check(ordinary["ok"] as? Bool == false && calls == 0, "the planner cannot send mail as the dot")
        let stopped = rig.act(action, expect: nil, id: "dot30", task: "dot", during: { rig.hands.cancel("dot30") })
        check(stopped["ok"] as? Bool == false && calls == 0, "a stopped hand-off never reached Mail")
        let sent = rig.act(action, expect: nil, id: "dot31", task: "dot")
        check(sent["ok"] as? Bool == true && calls == 1, "the approved hand-off went once")
    }

    static func theDotsEmailGoesOnceAndNeverStartsMail() {
        typealias Answer = Result<NSAppleEventDescriptor, SkillScriptError>
        var calls: [(handler: String, params: [String])] = []
        var answer: (String) -> Answer = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        var running = true
        let (mail, was) = (Skills.mail, Skills.mailRunning)
        defer { Skills.mail = mail; Skills.mailRunning = was }
        Skills.mailRunning = { running }
        Skills.mail = { _, handler, params, notAllowed, done in
            calls.append((handler, params.map { $0.stringValue ?? "" }))
            done(answer(notAllowed))
        }
        func run(_ name: String, _ args: [String: Any]) -> (ok: Bool, error: String?, data: [String: Any]?) {
            var r: (ok: Bool, error: String?, data: [String: Any]?) = (false, "no answer", nil)
            Skills.run(name, args) { ok, e, d in r = (ok, e, d as? [String: Any]) }
            return r
        }
        let ask: [String: Any] = ["ref": "R-AB23", "to": "dot@example.com", "from": "me@example.com", "body": "Fix the footer."]

        // A request that is not valid starts nothing.
        for bad in [["ref": "R-ab23"], ["ref": "R-AB2"], ["ref": "R-AB2O"], ["to": "x"], ["to": "a@b.com, c@d.com"], ["from": "me"], ["body": ""], ["body": "x\u{0}y"]] as [[String: Any]] {
            let r = run("mail.dot_send", ask.merging(bad) { $1 })
            check(r.ok == false && r.error == "bad_args", "refused: \(bad)")
        }
        check(calls.isEmpty, "no script ran for a bad request: \(calls.count)")

        // Mail is not open: it is not opened for this.
        running = false
        for (name, args) in [("mail.dot_send", ask), ("mail.dot_sent", ["ref": "R-AB23", "from": "me@example.com"]),
                             ("mail.dot_replies", ["from": "dot@example.com", "refs": ["R-AB23"]]), ("mail.accounts", [:])] as [(String, [String: Any])] {
            check(run(name, args).error == "not_running", "\(name) with Mail closed")
        }
        check(calls.isEmpty, "nothing was asked of a Mail that is not open")
        running = true

        // The click's message goes once, with the reference in the subject.
        let first = run("mail.dot_send", ask)
        check(first.ok && calls.count == 1 && calls[0].handler == "dotSend", "sent")
        check(calls[0].params == ["Robin R-AB23", "Fix the footer.", "dot@example.com", "me@example.com"], "the subject, the words, to, from: \(calls[0].params)")
        let twice = run("mail.dot_send", ask)
        check(!twice.ok && twice.error == "already_handed" && calls.count == 1, "the same reference never goes twice")

        // Mail said no before it took the message: the same message may be tried again. Nothing else may.
        answer = { _ in .success(NSAppleEventDescriptor(string: "no_account")) }
        var other = ask; other["ref"] = "R-CD45"
        check(run("mail.dot_send", other).error == "no_account", "the sender is not an account")
        answer = { .failure(.init(message: $0)) }
        check(run("mail.dot_send", other).error == "not_allowed", "macOS did not allow it")
        answer = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        check(run("mail.dot_send", other).ok, "and after the user allowed it, it goes")
        let subjects = calls.filter { $0.handler == "dotSend" }.compactMap { $0.params.first }
        check(subjects == ["Robin R-AB23", "Robin R-CD45", "Robin R-CD45", "Robin R-CD45"],
              "Only the second message can retry, after two refusals and before acceptance")

        // Mail took it and did not answer: nobody knows, so it stays closed to a second try.
        var silent = ask; silent["ref"] = "R-EF67"
        answer = { _ in .failure(.init(message: appSilent)) }
        let r = run("mail.dot_send", silent)
        check(!r.ok && r.error == appSilent, "no answer is not a refusal")
        answer = { _ in .success(NSAppleEventDescriptor(string: "sent")) }
        check(run("mail.dot_send", silent).error == "already_handed", "and it is not sent again")

        var refused = ask; refused["ref"] = "R-XT73"
        answer = { _ in .success(NSAppleEventDescriptor(string: "not_sent")) }
        let declined = run("mail.dot_send", refused)
        check(!declined.ok && declined.error == "not_sent", "a false result from Mail is not a delivery")
        var uncertain = ask; uncertain["ref"] = "R-KT73"
        answer = { _ in .success(NSAppleEventDescriptor(string: "")) }
        check(!run("mail.dot_send", uncertain).ok && run("mail.dot_send", uncertain).error == "already_handed",
              "an unexpected answer is neither success nor permission to resend")

        // The look in Sent and Outbox only reads.
        for found in ["outbox", "sent", "none"] {
            answer = { _ in .success(NSAppleEventDescriptor(string: found)) }
            check(run("mail.dot_sent", ["ref": "R-EF67", "from": "me@example.com"]).data?["found"] as? String == found, "found \(found)")
        }
        check(calls.map(\.handler).allSatisfy { ["dotSend", "dotSent"].contains($0) }, "only the fixed scripts ran: \(Set(calls.map(\.handler)))")
    }

    static func aReplyIsReturnedWithoutWhatItQuotes() {
        let rows = [
            (subject: "Re: Robin R-AB23", body: "Done. The footer is fixed.\n\nOn Mon, 21 Dec 2026 at 10:00, Me wrote:\n> Fix the footer."),
            (subject: "Newsletter", body: "Nothing about it"),
            (subject: "Re: something", body: "Thanks for R-CD45, shipped.\n> older"),
        ]
        let r = SkillArgs.dotReplies(rows, refs: ["R-AB23", "R-CD45", "R-EF67"])
        check(r.count == 2, "one reply for each reference that has one: \(r.count)")
        check(r.first?["ref"] == "R-AB23" && r.first?["text"] == "Done. The footer is fixed.", "the quoted message is cut: \(r.first?["text"] ?? "")")
        check(r.last?["ref"] == "R-CD45" && r.last?["text"] == "Thanks for R-CD45, shipped.", "a reference in the text counts")
        let long = SkillArgs.dotReplies([(subject: "Robin R-AB23", body: String(repeating: "x", count: 9000))], refs: ["R-AB23"])
        check(long.first?["text"]?.count == 4000, "a long reply is cut at 4000")
        check(SkillArgs.dotRef("R-AB23") == "R-AB23" && SkillArgs.dotRef("R-AB20") == nil && SkillArgs.dotRefs([]) == nil && SkillArgs.dotRefs(["R-AB23", "x"]) == nil, "references")
    }
}
