import AppKit

// Work that leaves the Mac: the mail skill and the link to the user's dot. No app is opened and no script runs: a Mail
// and an opener of the tests answer.

extension Tests {
    static func dotTests() {
        aDraftIsSentOnce()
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
}
