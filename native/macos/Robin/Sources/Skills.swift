import AppKit
import EventKit

// P3 Skills (docs/HANDS.md section 2). `Skills.run` is the one entry point: the app's Hands dispatch calls it for
// `act{action:{kind:"skill", name, args}}` and sends `act_result{ok, error, data}` from the callback.
//
// Rules held here:
// - Every argument is validated before anything runs. AppleScript is never built from user text: the scripts below are
//   fixed, and values reach them as handler parameters.
// - What a skill returns goes to the callback only. Logs hold the skill name, the outcome and the time, never data.
// - `done` is called exactly once, on the main actor.

typealias SkillDone = @MainActor (Bool, String?, Any?) -> Void

@MainActor
enum Skills {
    /// Declared risk per skill. The daemon needs the user's OK for write, send and delete.
    static let risk: [String: String] = [
        "mail.compose": "write", "mail.send_draft": "send", "mail.unread": "read",
        "mail.accounts": "read", "mail.dot_send": "send", "mail.dot_sent": "read", "mail.dot_replies": "read",
        "calendar.today": "read", "calendar.create": "write",
        "finder.reveal": "read", "finder.find": "read", "finder.new_folder": "write", "finder.trash": "delete",
        "browser.tabs": "read", "browser.open": "write", "browser.read": "read",
        "browser.click": "write", "browser.fill": "write",
    ]

    /// Ids of Mail messages composed by `mail.compose` in this run. `mail.send_draft` sends only these.
    private static var composed: Set<Int> = []
    /// Drafts that went to Mail to be sent. Mail may have sent one without an answer, so none is sent a second time.
    private static var handedOver: Set<Int> = []
    /// Tests put a Mail of their own here. Without one, the script runs in the real Mail (see `runMail`).
    static var mail: (@MainActor (String, String, [NSAppleEventDescriptor], String,
                                  @escaping @MainActor (Result<NSAppleEventDescriptor, SkillScriptError>) -> Void) -> Void)?

    /// Runs a script in Mail. A stop that is set before the script starts ends it with `ActStop.error`, and nothing ran.
    @MainActor
    private static func runMail(_ source: String, _ handler: String, _ params: [NSAppleEventDescriptor], _ stop: ActStop,
                                _ done: @escaping @MainActor (Result<NSAppleEventDescriptor, SkillScriptError>) -> Void) {
        guard let fake = mail else {
            return AppleScriptCall.run(source, handler: handler, params, notAllowed: mailNotAllowed, stop, done)
        }
        if stop.isSet { return done(.failure(.init(message: ActStop.error))) }
        fake(source, handler, params, mailNotAllowed, done)
    }

    /// References of dot emails that went to Mail to be sent. One reference goes once, also when Mail gave no answer.
    private static var dotHanded: Set<String> = []
    /// Whether Mail is open. The dot skills never open it. Tests put an answer of their own here.
    static var mailRunning: () -> Bool = { !NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.mail").isEmpty }
    private static let store = EKEventStore()

    /// `stop`: what still waits when it is set (a permission prompt, another script, the next file) does not happen.
    static func run(_ name: String, _ args: [String: Any], _ stop: ActStop = ActStop(), _ done: @escaping @MainActor (Bool, String?, Any?) -> Void) {
        let t0 = Date()
        let finish: SkillDone = { ok, err, data in
            log("skill \(name) ok=\(ok) ms=\(Int(Date().timeIntervalSince(t0) * 1000))")
            done(ok, err, data)
        }
        switch name {
        case "mail.compose": mailCompose(args, stop, finish)
        case "mail.send_draft": mailSendDraft(args, stop, finish)
        case "mail.unread": mailUnread(args, stop, finish)
        case "mail.accounts": mailAccounts(stop, finish)
        case "mail.dot_send": dotSend(args, stop, finish)
        case "mail.dot_sent": dotSent(args, stop, finish)
        case "mail.dot_replies": dotReplies(args, stop, finish)
        case "calendar.today": calendarToday(args, stop, finish)
        case "calendar.create": calendarCreate(args, stop, finish)
        case "finder.reveal": finderReveal(args, finish)
        case "finder.find": finderFind(args, finish)
        case "finder.new_folder": finderNewFolder(args, finish)
        case "finder.trash": finderTrash(args, stop, finish)
        case "browser.tabs": browser("tabs", [:], 10, stop, finish)
        case "browser.open":
            guard let u = SkillArgs.httpsURL(args["url"]) else { return finish(false, "url must be a valid https address", nil) }
            browser("open", ["url": u], 15, stop, finish)
        case "browser.read":
            guard let tab = SkillArgs.optionalTab(args["tab"]) else { return finish(false, "tab must be a tab id", nil) }
            browser("read", tab.map { ["tab": $0] } ?? [:], 20, stop, finish)
        case "browser.click":
            let sel = SkillArgs.string(args["selector"], max: 300), text = SkillArgs.string(args["text"], max: 200)
            guard (sel == nil) != (text == nil) else { return finish(false, "give either selector or text", nil) }
            guard let tab = SkillArgs.optionalTab(args["tab"]) else { return finish(false, "tab must be a tab id", nil) }
            var a: [String: Any] = [:]
            if let sel { a["selector"] = sel }
            if let text { a["text"] = text }
            if let tab { a["tab"] = tab }
            browser("click", a, 15, stop, finish)
        case "browser.fill":
            guard let sel = SkillArgs.string(args["selector"], max: 300) else { return finish(false, "selector is required", nil) }
            guard let text = SkillArgs.string(args["text"], max: 10_000, allowEmpty: true, multiline: true) else { return finish(false, "text is required (up to 10000 characters)", nil) }
            guard let tab = SkillArgs.optionalTab(args["tab"]) else { return finish(false, "tab must be a tab id", nil) }
            var a: [String: Any] = ["selector": sel, "text": text]
            if let tab { a["tab"] = tab }
            browser("fill", a, 15, stop, finish)
        default:
            finish(false, "unknown skill", nil)
        }
    }

    /// Starts the browser socket now instead of at the first browser skill. Optional.
    static func startBrowserBridge() { _ = BrowserBridge.shared.start() }

    // MARK: Mail

    private static let mailNotAllowed = "Allow Robin to control Mail: System Settings > Privacy & Security > Automation."

    private static func mailCompose(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let to = SkillArgs.emails(args["to"]) else { return done(false, "to must be a list of up to 20 email addresses", nil) }
        guard let subject = SkillArgs.string(args["subject"], max: 500, allowEmpty: true) else { return done(false, "subject must be text up to 500 characters on one line", nil) }
        guard let body = SkillArgs.string(args["body"], max: 20_000, allowEmpty: true, multiline: true) else { return done(false, "body must be text up to 20000 characters", nil) }
        let src = """
        on compose(toList, subj, bodyText)
            tell application "Mail"
                with timeout of 25 seconds
                    set m to make new outgoing message with properties {visible:true, subject:subj, content:bodyText}
                    repeat with i from 1 to count of toList
                        tell m to make new to recipient at end of to recipients with properties {address:(item i of toList)}
                    end repeat
                    activate
                    return id of m
                end timeout
            end tell
        end compose
        """
        let list = NSAppleEventDescriptor.list()
        for (i, a) in to.enumerated() { list.insert(NSAppleEventDescriptor(string: a), at: i + 1) }
        runMail(src, "compose", [list, NSAppleEventDescriptor(string: subject), NSAppleEventDescriptor(string: body)], stop) { r in
            switch r {
            case .failure(let e): done(false, e.message, nil)
            case .success(let d):
                let id = Int(d.int32Value)
                composed.insert(id)
                // Mail counts from the start again after it was quit: this is another draft.
                handedOver.remove(id)
                done(true, nil, ["id": id])
            }
        }
    }

    private static func mailSendDraft(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let id = SkillArgs.int(args["id"], 1...Int(Int32.max), default: nil) else { return done(false, "id must be the id mail.compose returned", nil) }
        guard !handedOver.contains(id) else { return done(false, "that draft may already have been sent. Do not send it again. Look in the Sent mailbox first", nil) }
        guard composed.remove(id) != nil else { return done(false, "that draft was not composed by Robin in this run", nil) }
        handedOver.insert(id)
        let src = """
        on sendDraft(theId)
            tell application "Mail"
                with timeout of 25 seconds
                    set m to first outgoing message whose id is theId
                    send m
                end timeout
            end tell
            return "sent"
        end sendDraft
        """
        runMail(src, "sendDraft", [NSAppleEventDescriptor(int32: Int32(id))], stop) { r in
            switch r {
            case .failure(let e):
                // macOS did not let Robin near Mail, or a stop came before the script began: nothing was sent.
                if e.message == mailNotAllowed || e.message == ActStop.error, handedOver.remove(id) != nil { composed.insert(id) }
                let gone = e.message.contains("Can\u{2019}t get") || e.message.contains("Can't get")
                done(false, gone ? "the draft is no longer open in Mail" : e.message, nil)
            case .success: done(true, nil, ["sent": true])
            }
        }
    }

    private static func mailUnread(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let limit = SkillArgs.int(args["limit"], 1...20, default: 10) else { return done(false, "limit must be 1 to 20", nil) }
        let src = """
        on unread(maxCount)
            set out to {}
            tell application "Mail"
                with timeout of 25 seconds
                    set msgs to (messages of inbox whose read status is false)
                    set n to count of msgs
                    if n > maxCount then set n to maxCount
                    repeat with i from 1 to n
                        set m to item i of msgs
                        set end of out to {sender of m, subject of m, date received of m}
                    end repeat
                end timeout
            end tell
            return out
        end unread
        """
        runMail(src, "unread", [NSAppleEventDescriptor(int32: Int32(limit))], stop) { r in
            switch r {
            case .failure(let e): done(false, e.message, nil)
            case .success(let d):
                var out: [[String: String]] = []
                let n = d.numberOfItems
                if n > 0 {
                    for i in 1...n {
                        guard let row = d.atIndex(i), row.numberOfItems >= 3 else { continue }
                        let date = row.atIndex(3)?.dateValue
                        out.append(["from": row.atIndex(1)?.stringValue ?? "", "subject": row.atIndex(2)?.stringValue ?? "",
                                    "date": date.map { SkillArgs.iso($0) } ?? ""])
                    }
                }
                done(true, nil, out)
            }
        }
    }

    // MARK: Mail for the dot (docs/JOBS.md section 6)
    //
    // Only robind asks for these, with `task: "dot"`, and only after the user clicked "Send email" on a card. Errors are
    // codes: `not_allowed`, `no_account`, `not_running` and `bad_args` all mean that nothing left the Mac. Any other
    // error, or none, means nobody knows. Mail is never started here, and what a reply says is only returned.

    private static func dotMailReady(_ done: @escaping SkillDone) -> Bool {
        guard mailRunning() else { done(false, "not_running", nil); return false }
        return true
    }

    private static func mailAccounts(_ stop: ActStop, _ done: @escaping SkillDone) {
        guard dotMailReady(done) else { return }
        let src = """
        on accounts()
            set out to {}
            tell application "Mail"
                with timeout of 25 seconds
                    repeat with a in accounts
                        repeat with e in (email addresses of a)
                            set end of out to (e as text)
                        end repeat
                    end repeat
                end timeout
            end tell
            return out
        end accounts
        """
        runMail(src, "accounts", [], stop) { r in
            switch r {
            case .failure(let e): done(false, e.message == mailNotAllowed ? "not_allowed" : e.message, nil)
            case .success(let d):
                var out: [String] = []
                if d.numberOfItems > 0 { for i in 1...d.numberOfItems { if let a = d.atIndex(i)?.stringValue, SkillArgs.isEmail(a) { out.append(a) } } }
                done(true, nil, ["accounts": out])
            }
        }
    }

    private static func dotSend(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let ref = SkillArgs.dotRef(args["ref"]), let to = SkillArgs.string(args["to"], max: 254), SkillArgs.isEmail(to),
              let from = SkillArgs.string(args["from"], max: 254), SkillArgs.isEmail(from),
              let body = SkillArgs.string(args["body"], max: 20_000, multiline: true) else { return done(false, "bad_args", nil) }
        guard dotMailReady(done) else { return }
        guard !dotHanded.contains(ref) else { return done(false, "already_handed", nil) }
        dotHanded.insert(ref)
        let src = """
        on dotSend(subj, bodyText, toAddr, fromAddr)
            tell application "Mail"
                with timeout of 25 seconds
                    set known to false
                    repeat with a in accounts
                        if (email addresses of a) contains fromAddr then set known to true
                    end repeat
                    if not known then return "no_account"
                    set m to make new outgoing message with properties {visible:false, subject:subj, content:bodyText, sender:fromAddr}
                    tell m to make new to recipient at end of to recipients with properties {address:toAddr}
                    if (send m) is false then return "not_sent"
                end timeout
            end tell
            return "sent"
        end dotSend
        """
        let params = ["Robin \(ref)", body, to, from].map { NSAppleEventDescriptor(string: $0) }
        runMail(src, "dotSend", params, stop) { r in
            switch r {
            case .failure(let e):
                // macOS did not let Robin near Mail: nothing was sent.
                if e.message == mailNotAllowed { dotHanded.remove(ref); return done(false, "not_allowed", nil) }
                done(false, e.message, nil)
            case .success(let d):
                switch d.stringValue {
                case "sent": done(true, nil, ["sent": true])
                case "no_account", "not_sent":
                    dotHanded.remove(ref)
                    done(false, d.stringValue, nil)
                default: done(false, "unknown", nil)
                }
            }
        }
    }

    private static func dotSent(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let ref = SkillArgs.dotRef(args["ref"]), let from = SkillArgs.string(args["from"], max: 254), SkillArgs.isEmail(from) else { return done(false, "bad_args", nil) }
        guard dotMailReady(done) else { return }
        let src = """
        on dotSent(subj)
            tell application "Mail"
                with timeout of 25 seconds
                    if (count of (messages of outbox whose subject is subj)) > 0 then return "outbox"
                    if (count of (messages of sent mailbox whose subject is subj)) > 0 then return "sent"
                end timeout
            end tell
            return "none"
        end dotSent
        """
        runMail(src, "dotSent", [NSAppleEventDescriptor(string: "Robin \(ref)")], stop) { r in
            switch r {
            case .failure(let e): done(false, e.message == mailNotAllowed ? "not_allowed" : e.message, nil)
            case .success(let d): done(true, nil, ["found": d.stringValue == "outbox" ? "outbox" : d.stringValue == "sent" ? "sent" : "none"])
            }
        }
    }

    private static func dotReplies(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let from = SkillArgs.string(args["from"], max: 254), SkillArgs.isEmail(from), let refs = SkillArgs.dotRefs(args["refs"]) else { return done(false, "bad_args", nil) }
        guard dotMailReady(done) else { return }
        // The newest 30 messages from that address. Nothing is marked as read or moved.
        let src = """
        on dotReplies(fromAddr)
            set out to {}
            tell application "Mail"
                with timeout of 25 seconds
                    set msgs to (messages of inbox whose sender contains fromAddr)
                    set n to count of msgs
                    if n > 30 then set n to 30
                    repeat with i from 1 to n
                        set m to item i of msgs
                        set end of out to {subject of m, content of m}
                    end repeat
                end timeout
            end tell
            return out
        end dotReplies
        """
        runMail(src, "dotReplies", [NSAppleEventDescriptor(string: from)], stop) { r in
            switch r {
            case .failure(let e): done(false, e.message == mailNotAllowed ? "not_allowed" : e.message, nil)
            case .success(let d):
                var rows: [(subject: String, body: String)] = []
                if d.numberOfItems > 0 {
                    for i in 1...d.numberOfItems {
                        guard let row = d.atIndex(i), row.numberOfItems >= 2 else { continue }
                        rows.append((row.atIndex(1)?.stringValue ?? "", row.atIndex(2)?.stringValue ?? ""))
                    }
                }
                done(true, nil, ["replies": SkillArgs.dotReplies(rows, refs: refs)])
            }
        }
    }

    // MARK: Calendar (EventKit)

    private static let calendarOff = "Calendar access is off. Open Robin’s settings to allow it."

    /// Runs `body` once Robin has full calendar access, asking the first time.
    private static func withCalendar(_ stop: ActStop, _ done: @escaping SkillDone, _ body: @escaping @MainActor () -> Void) {
        switch EKEventStore.authorizationStatus(for: .event) {
        case .fullAccess:
            body()
        case .notDetermined:
            store.requestFullAccessToEvents { granted, _ in
                Task { @MainActor in
                    // The prompt can stay open for minutes.
                    if stop.isSet { return done(false, ActStop.error, nil) }
                    granted ? body() : done(false, calendarOff, nil)
                }
            }
        default:
            done(false, calendarOff, nil)
        }
    }

    private static func eventDict(_ e: EKEvent) -> [String: Any] {
        var d: [String: Any] = ["title": e.title ?? "", "start": SkillArgs.iso(e.startDate), "end": SkillArgs.iso(e.endDate),
                                "allDay": e.isAllDay, "calendar": e.calendar?.title ?? ""]
        if let l = e.location, !l.isEmpty { d["location"] = l }
        return d
    }

    private static func calendarToday(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let days = SkillArgs.int(args["days"], 1...31, default: 1) else { return done(false, "days must be 1 to 31", nil) }
        withCalendar(stop, done) {
            let cal = Calendar.current
            let now = Date()
            guard let end = cal.date(byAdding: .day, value: days, to: cal.startOfDay(for: now)) else { return done(false, "bad date range", nil) }
            let p = store.predicateForEvents(withStart: now, end: end, calendars: nil)
            let events = store.events(matching: p).sorted { $0.startDate < $1.startDate }
            done(true, nil, events.prefix(50).map(eventDict))
        }
    }

    private static func calendarCreate(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let title = SkillArgs.string(args["title"], max: 200) else { return done(false, "title is required (one line, up to 200 characters)", nil) }
        guard let start = SkillArgs.date(args["start"]), let end = SkillArgs.date(args["end"]) else { return done(false, "start and end must be ISO 8601 times such as 2026-12-21T15:00:00", nil) }
        guard end > start, end.timeIntervalSince(start) <= 14 * 86_400 else { return done(false, "end must be after start, within 14 days", nil) }
        var notes: String?
        if args["notes"] != nil && !(args["notes"] is NSNull) {
            guard let n = SkillArgs.string(args["notes"], max: 5000, allowEmpty: true, multiline: true) else { return done(false, "notes must be text up to 5000 characters", nil) }
            notes = n
        }
        withCalendar(stop, done) {
            guard let target = store.defaultCalendarForNewEvents else { return done(false, "no calendar accepts new events", nil) }
            let e = EKEvent(eventStore: store)
            e.calendar = target
            e.title = title
            e.startDate = start
            e.endDate = end
            if let notes, !notes.isEmpty { e.notes = notes }
            do {
                try store.save(e, span: .thisEvent, commit: true)
                done(true, nil, ["id": e.eventIdentifier ?? "", "title": title, "start": SkillArgs.iso(start), "end": SkillArgs.iso(end)])
            } catch {
                done(false, "could not save the event", nil)
            }
        }
    }

    // MARK: Finder

    private static func finderReveal(_ args: [String: Any], _ done: SkillDone) {
        guard let p = SkillArgs.absolutePath(args["path"]) else { return done(false, "path must be an absolute path", nil) }
        guard FileManager.default.fileExists(atPath: p) else { return done(false, "no such file or folder", nil) }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: p)])
        done(true, nil, ["path": p])
    }

    private static func finderFind(_ args: [String: Any], _ done: @escaping SkillDone) {
        guard let q = SkillArgs.string(args["query"], max: 200) else { return done(false, "query is required (one line, up to 200 characters)", nil) }
        // mdfind reads a leading "-" as an option even after -name, so such queries are refused.
        guard !q.hasPrefix("-") else { return done(false, "query cannot start with a dash", nil) }
        guard let limit = SkillArgs.int(args["limit"], 1...20, default: 10) else { return done(false, "limit must be 1 to 20", nil) }
        let home = NSHomeDirectory()
        // `mdfind -name <query>`: the query is one argument to a process, never a shell string or a Spotlight expression.
        SkillProcess.run("/usr/bin/mdfind", ["-name", q], timeout: 10, maxBytes: 2_000_000) { status, out in
            Task { @MainActor in
                guard let out else { return done(false, "Spotlight search failed", nil) }
                _ = status
                done(true, nil, SkillArgs.parseMdfind(out, home: home, limit: limit))
            }
        }
    }

    private static func finderNewFolder(_ args: [String: Any], _ done: SkillDone) {
        guard let parent = SkillArgs.absolutePath(args["parent"]) else { return done(false, "parent must be an absolute path", nil) }
        guard let name = SkillArgs.folderName(args["name"]) else { return done(false, "name is not a valid folder name", nil) }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: parent, isDirectory: &isDir), isDir.boolValue else { return done(false, "parent is not a folder", nil) }
        let url = URL(fileURLWithPath: parent).appendingPathComponent(name, isDirectory: true)
        if FileManager.default.fileExists(atPath: url.path) { return done(false, "a file or folder with that name already exists", nil) }
        do {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
            done(true, nil, ["path": url.path])
        } catch {
            done(false, "could not create the folder", nil)
        }
    }

    private static func finderTrash(_ args: [String: Any], _ stop: ActStop, _ done: @escaping SkillDone) {
        guard let raw = args["paths"] as? [Any], !raw.isEmpty, raw.count <= 20 else { return done(false, "paths must be a list of 1 to 20 paths", nil) }
        var paths: [String] = []
        for r in raw {
            guard let p = SkillArgs.absolutePath(r) else { return done(false, "every path must be an absolute path", nil) }
            paths.append(p)
        }
        trash(paths, stop, done)
    }

    /// Off the main thread: a slow disk must not freeze the cards or a stop. Nothing is removed for good: `trashItem`
    /// moves to the Trash and can be put back.
    static func trash(_ paths: [String], _ stop: ActStop, refusal: @escaping @Sendable (String) -> String? = trashRefusal,
                      move: @escaping @Sendable (String) throws -> Void = { try FileManager.default.trashItem(at: URL(fileURLWithPath: $0), resultingItemURL: nil) },
                      _ done: @escaping SkillDone) {
        Task.detached(priority: .userInitiated) {
            for p in paths { if let why = refusal(p) { return await done(false, why, nil) } }
            var trashed: [String] = [], failed: [String] = []
            for p in paths {
                if stop.isSet { failed.append(p); continue }
                do { try move(p); trashed.append(p) } catch { failed.append(p) }
            }
            let (moved, rest) = (trashed, failed)
            await MainActor.run {
                done(rest.isEmpty, rest.isEmpty ? nil : "moved \(moved.count) of \(paths.count) to the Trash", ["trashed": moved, "failed": rest])
            }
        }
    }

    nonisolated private static func trashRefusal(_ p: String) -> String? {
        if let why = SkillArgs.trashRefusal(p, home: NSHomeDirectory()) { return why }
        return (try? FileManager.default.attributesOfItem(atPath: p)) == nil ? "no such file or folder" : nil
    }

    // MARK: Browser

    private static func browser(_ cmd: String, _ args: [String: Any], _ timeout: TimeInterval, _ stop: ActStop, _ done: @escaping SkillDone) {
        BrowserBridge.shared.request(cmd: cmd, args: args, timeout: timeout, stop: stop, done: done)
    }
}

// MARK: - Validation and parsing (pure)

enum SkillArgs {
    /// Text of `max` characters or fewer. One line unless `multiline`. No control characters. Nil when invalid.
    static func string(_ v: Any?, max: Int, allowEmpty: Bool = false, multiline: Bool = false) -> String? {
        guard let s = v as? String, s.count <= max else { return nil }
        if !allowEmpty && s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return nil }
        for u in s.unicodeScalars {
            if u.value == 0 { return nil }
            if multiline { if u.value < 32 && u != "\n" && u != "\r" && u != "\t" { return nil } }
            else if u.value < 32 || u.value == 0x7F { return nil }
        }
        return s
    }

    static func int(_ v: Any?, _ range: ClosedRange<Int>, default d: Int?) -> Int? {
        if v == nil || v is NSNull { return d }
        if let n = v as? NSNumber {
            if CFGetTypeID(n) == CFBooleanGetTypeID() { return nil }
            guard n.doubleValue == n.doubleValue.rounded() else { return nil }
            let i = n.intValue
            return range.contains(i) ? i : nil
        }
        if let s = v as? String, let i = Int(s), range.contains(i) { return i }
        return nil
    }

    /// Absent (or null) gives `.some(nil)`. A tab id gives `.some(id)`. Anything else gives nil.
    static func optionalTab(_ v: Any?) -> Int?? {
        if v == nil || v is NSNull { return .some(nil) }
        if let i = int(v, 0...Int(Int32.max), default: nil) { return .some(i) }
        return nil
    }

    static func httpsURL(_ v: Any?) -> String? {
        guard let s = string(v, max: 2000), let u = URL(string: s), u.scheme == "https", let h = u.host, !h.isEmpty else { return nil }
        return u.absoluteString
    }

    private static let refLetters = Set("23456789ABCDEFGHJKLMNPQRSTUVWXYZ")

    /// `R-` and four letters or digits: the reference robind gives a request to the dot.
    static func dotRef(_ v: Any?) -> String? {
        guard let s = v as? String, s.count == 6, s.hasPrefix("R-"), s.dropFirst(2).allSatisfy({ refLetters.contains($0) }) else { return nil }
        return s
    }

    /// One to four references.
    static func dotRefs(_ v: Any?) -> [String]? {
        guard let a = v as? [Any], (1...4).contains(a.count) else { return nil }
        let r = a.compactMap(dotRef)
        return r.count == a.count ? r : nil
    }

    /// The replies that carry one of `refs` in the subject or in the first 6000 characters, newest first, one for each
    /// reference. The text is what the dot wrote, without the message it quotes, up to 4000 characters.
    static func dotReplies(_ rows: [(subject: String, body: String)], refs: [String]) -> [[String: String]] {
        var out: [[String: String]] = []
        for ref in refs {
            guard let row = rows.first(where: { $0.subject.contains(ref) || $0.body.prefix(6000).contains(ref) }) else { continue }
            var kept: [Substring] = []
            for line in row.body.split(separator: "\n", omittingEmptySubsequences: false) {
                let t = line.trimmingCharacters(in: .whitespaces)
                if t.hasPrefix(">") || (t.hasPrefix("On ") && t.hasSuffix("wrote:")) { break }
                kept.append(line)
            }
            let text = String(kept.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines).prefix(4000))
            if !text.isEmpty { out.append(["ref": ref, "text": text]) }
        }
        return out
    }

    /// 0 to 20 plain addresses. No names, lists, quotes or angle brackets.
    static func emails(_ v: Any?) -> [String]? {
        if v == nil || v is NSNull { return [] }
        guard let a = v as? [Any], a.count <= 20 else { return nil }
        var out: [String] = []
        for x in a {
            guard let s = x as? String, isEmail(s) else { return nil }
            out.append(s)
        }
        return out
    }

    static func isEmail(_ s: String) -> Bool {
        guard s.count <= 254 else { return false }
        let bad = CharacterSet.whitespacesAndNewlines.union(.controlCharacters).union(CharacterSet(charactersIn: ",;<>\"'()[]\\"))
        if s.rangeOfCharacter(from: bad) != nil { return false }
        let parts = s.split(separator: "@", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, parts[1].contains("."), !parts[1].hasPrefix("."), !parts[1].hasSuffix(".") else { return false }
        return true
    }

    /// An absolute path ("/…" or "~/…"), tidied (no "..", no double slashes). Nil when not a path.
    static func absolutePath(_ v: Any?) -> String? {
        guard let s = string(v, max: 1024), s.hasPrefix("/") || s == "~" || s.hasPrefix("~/") else { return nil }
        let expanded = (s as NSString).expandingTildeInPath
        return URL(fileURLWithPath: expanded).standardizedFileURL.path
    }

    static func folderName(_ v: Any?) -> String? {
        guard let s = string(v, max: 255) else { return nil }
        let n = s.trimmingCharacters(in: .whitespaces)
        if n.isEmpty || n == "." || n == ".." || n.contains("/") || n.contains(":") { return nil }
        return n
    }

    /// Why Robin will not move this path to the Trash, or nil.
    /// Compared case-insensitively (APFS is) and after resolving symlinks, so a link or "/users" cannot dodge it.
    static func trashRefusal(_ rawPath: String, home rawHome: String) -> String? {
        func norm(_ s: String) -> String { URL(fileURLWithPath: s).resolvingSymlinksInPath().standardizedFileURL.path.lowercased() }
        let path = norm(rawPath), home = norm(rawHome)
        let top: Set<String> = ["/", "/users", "/applications", "/system", "/library", "/usr", "/bin", "/sbin", "/etc", "/var", "/private", "/opt", "/volumes", home]
        if top.contains(path) { return "refusing to trash a system or home folder" }
        for p in ["/system/", "/usr/", "/bin/", "/sbin/", "/etc/", "/library/", "/private/", home + "/library/"] where path.hasPrefix(p) {
            return "refusing to trash system or Library files"
        }
        if path.hasPrefix(home + "/"), !path.dropFirst(home.count + 1).contains("/") {
            return "refusing to trash a top-level folder of your home folder"
        }
        return nil
    }

    /// `mdfind` output: one path per line. Drops hidden items, system and Library files and app internals, puts the
    /// home folder first, keeps at most `limit`.
    static func parseMdfind(_ out: String, home: String, limit: Int) -> [[String: String]] {
        let skip = ["/System/", "/private/", "/usr/", "/Library/", "/bin/", "/sbin/", "/opt/", home + "/Library/"]
        var mine: [String] = [], other: [String] = []
        for line in out.split(separator: "\n") {
            let p = String(line)
            guard p.hasPrefix("/"), !skip.contains(where: { p.hasPrefix($0) }), !p.contains(".app/") else { continue }
            if p.split(separator: "/").contains(where: { $0.hasPrefix(".") }) { continue }
            if p.hasPrefix(home + "/") { mine.append(p) } else { other.append(p) }
        }
        return (mine + other).prefix(limit).map { ["name": ($0 as NSString).lastPathComponent, "path": $0] }
    }

    /// Local time with offset, for example 2026-12-20T15:00:00+05:30.
    static func iso(_ d: Date) -> String {
        let f = ISO8601DateFormatter()
        f.timeZone = .current
        f.formatOptions = [.withInternetDateTime]
        return f.string(from: d)
    }

    /// ISO 8601 with or without zone and seconds. Without a zone it is local time.
    static func date(_ v: Any?) -> Date? {
        guard let s = string(v, max: 40) else { return nil }
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime]
        if let d = f.date(from: s) { return d }
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: s) { return d }
        let l = DateFormatter()
        l.locale = Locale(identifier: "en_US_POSIX")
        l.timeZone = .current
        for fmt in ["yyyy-MM-dd'T'HH:mm:ss", "yyyy-MM-dd'T'HH:mm", "yyyy-MM-dd HH:mm:ss", "yyyy-MM-dd HH:mm"] {
            l.dateFormat = fmt
            if let d = l.date(from: s) { return d }
        }
        return nil
    }
}

// MARK: - AppleScript with parameters

struct SkillScriptError: Error { let message: String }

/// Runs a fixed script by calling one of its handlers with parameters (an AppleEvent subroutine call). The values are
/// descriptors, so nothing the user said is ever parsed as script text. Scripts run one at a time off the main thread:
/// a slow app must not freeze the overlay, the keys or the microphone.
enum AppleScriptCall {
    private struct Box<T>: @unchecked Sendable { let value: T }
    private static let queue = DispatchQueue(label: "robin.applescript", qos: .userInitiated)

    @MainActor
    static func run(_ source: String, handler: String, _ params: [NSAppleEventDescriptor], notAllowed: String,
                    _ stop: ActStop, _ done: @escaping @MainActor (Result<NSAppleEventDescriptor, SkillScriptError>) -> Void) {
        let p = Box(value: params)
        queue.async {
            let r = Box(value: stop.isSet ? .failure(.init(message: ActStop.error)) : execute(source, handler: handler, p.value, notAllowed: notAllowed))
            DispatchQueue.main.async { MainActor.assumeIsolated { done(r.value) } }
        }
    }

    private static func fcc(_ s: String) -> UInt32 { s.utf8.reduce(0) { $0 << 8 | UInt32($1) } }

    private static func execute(_ source: String, handler: String, _ params: [NSAppleEventDescriptor], notAllowed: String) -> Result<NSAppleEventDescriptor, SkillScriptError> {
        guard let script = NSAppleScript(source: source) else { return .failure(.init(message: "script did not load")) }
        var err: NSDictionary?
        guard script.compileAndReturnError(&err) else { return .failure(.init(message: "script did not compile")) }
        let list = NSAppleEventDescriptor.list()
        for (i, p) in params.enumerated() { list.insert(p, at: i + 1) }
        let ev = NSAppleEventDescriptor(eventClass: fcc("ascr"), eventID: fcc("psbr"),
                                        targetDescriptor: NSAppleEventDescriptor(processIdentifier: getpid()),
                                        returnID: -1, transactionID: 0)
        ev.setParam(NSAppleEventDescriptor(string: handler.lowercased()), forKeyword: fcc("snam"))
        ev.setParam(list, forKeyword: fcc("----"))
        let r = script.executeAppleEvent(ev, error: &err)
        if let err {
            let code = (err[NSAppleScript.errorNumber] as? Int) ?? 0
            if code == -1743 { return .failure(.init(message: notAllowed)) }
            if code == -1712 { return .failure(.init(message: appSilent)) }
            let m = (err[NSAppleScript.errorMessage] as? String) ?? "script failed"
            return .failure(.init(message: String(m.prefix(200))))
        }
        return .success(r)
    }
}

// MARK: - Child process with a timeout

enum SkillProcess {
    /// Runs a program with an argument list (no shell). `completion(status, output)` is called once, on a background
    /// queue. Output is nil when the program could not start or ran past `timeout`. At most `maxBytes` are read.
    static func run(_ exe: String, _ args: [String], timeout: TimeInterval, maxBytes: Int, _ completion: @escaping @Sendable (Int32, String?) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: exe)
            p.arguments = args
            let pipe = Pipe()
            p.standardOutput = pipe
            p.standardError = FileHandle.nullDevice
            p.standardInput = FileHandle.nullDevice
            do { try p.run() } catch { return completion(-1, nil) }
            let timedOut = ManagedFlag()
            DispatchQueue.global().asyncAfter(deadline: .now() + timeout) {
                if p.isRunning { timedOut.set(); p.terminate() }
            }
            var data = Data()
            let h = pipe.fileHandleForReading
            while true {
                let chunk = h.availableData
                if chunk.isEmpty { break }
                data.append(chunk)
                if data.count >= maxBytes { p.terminate(); break }
            }
            p.waitUntilExit()
            if timedOut.value { return completion(p.terminationStatus, nil) }
            completion(p.terminationStatus, String(decoding: data, as: UTF8.self))
        }
    }

    private final class ManagedFlag: @unchecked Sendable {
        private let l = NSLock()
        private var v = false
        func set() { l.lock(); v = true; l.unlock() }
        var value: Bool { l.lock(); defer { l.unlock() }; return v }
    }
}

// MARK: - Browser bridge (Unix socket to robin-native-host)

private struct SendableBox: @unchecked Sendable { let v: Any? }

/// Listens on ~/Library/Application Support/Robin/browser.sock (mode 0600). `robin-native-host`, started by Chrome for
/// the Robin extension, connects and relays. Requests go out as one JSON line `{id, cmd, args}`, answers come back as
/// `{id, ok, data?|error?}`. The socket is created the first time a browser skill runs (or by `startBrowserBridge`).
final class BrowserBridge: @unchecked Sendable {
    static let shared = BrowserBridge()

    private struct Pending { let fd: Int32; let done: SkillDone }
    private let lock = NSLock()
    private let writeLock = NSLock()
    private var listener: Int32 = -1
    private var hosts: [Int32] = []
    private var pending: [String: Pending] = [:]

    static var path: String {
        if let p = ProcessInfo.processInfo.environment["ROBIN_BROWSER_SOCK"], !p.isEmpty { return p }
        return supportDir().appendingPathComponent("browser.sock").path
    }

    /// Creates the socket and starts accepting. Nil on success (or already running), else a reason.
    func start() -> String? {
        lock.lock(); defer { lock.unlock() }
        if listener >= 0 { return nil }
        let path = BrowserBridge.path
        let dir = (path as NSString).deletingLastPathComponent
        try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        unlink(path)
        let s = socket(AF_UNIX, SOCK_STREAM, 0)
        if s < 0 { return "could not open the browser socket" }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else { close(s); return "browser socket path too long" }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            for (i, b) in bytes.enumerated() { raw[i] = b }
            raw[bytes.count] = 0
        }
        let old = umask(0o177)   // created 0600
        let rc = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(s, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
        }
        umask(old)
        guard rc == 0, listen(s, 8) == 0 else { close(s); return "could not listen on the browser socket" }
        chmod(path, 0o600)
        listener = s
        Thread.detachNewThread { [self] in acceptLoop(s) }
        log("browser socket ready")
        return nil
    }

    private func acceptLoop(_ l: Int32) {
        while true {
            let c = accept(l, nil, nil)
            if c < 0 { if errno == EINTR { continue }; return }
            var uid: uid_t = 0, gid: gid_t = 0
            guard getpeereid(c, &uid, &gid) == 0, uid == geteuid() else { close(c); continue }
            var one: Int32 = 1
            setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
            lock.lock(); hosts.append(c); lock.unlock()
            log("browser host connected")
            Thread.detachNewThread { [self] in readLoop(c) }
        }
    }

    private func readLoop(_ fd: Int32) {
        var buf = [UInt8](repeating: 0, count: 65_536)
        var acc = Data()
        outer: while true {
            let n = buf.withUnsafeMutableBytes { read(fd, $0.baseAddress!, $0.count) }
            if n <= 0 { break }
            acc.append(contentsOf: buf[0..<n])
            while let nl = acc.firstIndex(of: 10) {
                let line = acc[acc.startIndex..<nl]
                acc.removeSubrange(acc.startIndex...nl)
                handle(Data(line), from: fd)
            }
            if acc.count > 1_048_576 { break outer }
        }
        lock.lock()
        hosts.removeAll { $0 == fd }
        let dead = pending.filter { $0.value.fd == fd }.map { $0.key }
        lock.unlock()
        close(fd)
        log("browser host disconnected")
        for id in dead { resolve(id, false, "the Chrome extension disconnected", nil) }
    }

    private func handle(_ line: Data, from fd: Int32) {
        guard let o = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any], let id = o["id"] as? String else { return }
        lock.lock(); let p = pending[id]; lock.unlock()
        guard let p, p.fd == fd else { return }
        if o["ok"] as? Bool == true { resolve(id, true, nil, o["data"]) }
        else { resolve(id, false, (o["error"] as? String).map { String($0.prefix(200)) } ?? "the browser refused", nil) }
    }

    /// Completes a pending request once.
    private func resolve(_ id: String, _ ok: Bool, _ err: String?, _ data: Any?) {
        lock.lock(); let p = pending.removeValue(forKey: id); lock.unlock()
        guard let p else { return }
        let box = SendableBox(v: data)
        let done = p.done
        Task { @MainActor in done(ok, err, box.v) }
    }

    private func fail(_ done: @escaping SkillDone, _ msg: String) {
        Task { @MainActor in done(false, msg, nil) }
    }

    /// Text for a timed-out click, fill or open. The daemon and the model must not treat it as "did not happen".
    static let unknownOutcome = "the browser did not answer: it may or may not have happened. Do not repeat it; check the page first"

    func request(cmd: String, args: [String: Any], timeout: TimeInterval, stop: ActStop = ActStop(), done: @escaping SkillDone) {
        let id = UUID().uuidString
        guard var line = try? JSONSerialization.data(withJSONObject: ["id": id, "cmd": cmd, "args": args] as [String: Any]) else {
            return fail(done, "bad arguments")
        }
        line.append(10)
        if let e = start() { return fail(done, e) }
        attempt(id: id, cmd: cmd, line: line, timeout: timeout, stop: stop, done: done, until: Date().addingTimeInterval(3))
    }

    /// Waits up to 3 s for the extension's host to connect (Chrome starts it, then it finds the socket within a second).
    private func attempt(id: String, cmd: String, line: Data, timeout: TimeInterval, stop: ActStop, done: @escaping SkillDone, until: Date) {
        if stop.isSet { return fail(done, ActStop.error) }
        lock.lock()
        if let fd = hosts.last {
            pending[id] = Pending(fd: fd, done: done)
            lock.unlock()
            if !writeAll(fd, line) { return resolve(id, false, "the Chrome extension disconnected", nil) }
            // A read that times out simply failed. A click or fill may have happened: say so, and never retry it.
            let mayHaveActed = cmd == "click" || cmd == "fill" || cmd == "open"
            let msg = mayHaveActed ? BrowserBridge.unknownOutcome : "the browser did not answer in time"
            DispatchQueue.global().asyncAfter(deadline: .now() + timeout) { [self] in resolve(id, false, msg, nil) }
            return
        }
        lock.unlock()
        if Date() >= until {
            return fail(done, "Robin\u{2019}s Chrome extension is not connected. Install it (README, Skills P3) and keep Chrome open.")
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.25) { [self] in
            attempt(id: id, cmd: cmd, line: line, timeout: timeout, stop: stop, done: done, until: until)
        }
    }

    private func writeAll(_ fd: Int32, _ data: Data) -> Bool {
        writeLock.lock(); defer { writeLock.unlock() }
        var off = 0
        while off < data.count {
            let w = data.withUnsafeBytes { write(fd, $0.baseAddress! + off, data.count - off) }
            if w <= 0 { return false }
            off += w
        }
        return true
    }
}
