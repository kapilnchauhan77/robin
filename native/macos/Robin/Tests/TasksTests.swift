import AppKit

// Tests of the Tasks tab: the notes of single apps in ~/Robin/apps.md, and the rows of the models and their settings.
// Every file is in a temporary folder with its own HOME. No window opens, robind is not there, and the notes and app IDs of
// these tests (in small letters below) must be in no log line.

private let lantern = "lantern note"

extension Tests {
    static func tasksTests() {
        logHasNone(of: [lantern, "com.example.zeta"], but: []) {
            appNotesAreRead()
            appNotesAreEdited()
            appNotesKeepTheLimits()
            do {
                try openingWritesNothing()
                try noteIsWrittenOnlyBySave()
                try otherTextOfTheFileStays()
                try aSectionChangedMeanwhile()
                try removingAnEntryAsks()
                try filesThatCantBeUsed()
                try aMissingFileThatTurnsUnreadableBeforeTheLastCheck()
                try aFailedWriteKeepsTheText()
                try modelRowsFollowRobind()
                try picksKeepOtherSettings()
                try plannerPreviewFollowsSavedAndActiveChoices()
            } catch { check(false, "the tasks tests could not run: \(error)") }
            fallbackAndSmallRows()
        }
    }

    // MARK: apps.md as text

    private static let sample = "intro\n\n## com.apple.mail\n- A\n- B\nstray\n\n## Notes\n- not an app\n\n## com.slack.app\n"

    private static func entries(_ text: String) -> [AppNotes.Entry] { AppNotes.read(text).items }

    private static func edited(_ e: AppNotes.Edit, _ text: String) -> String? {
        if case .success(let t) = AppNotes.apply(e, to: text) { t } else { nil }
    }
    private static func refused(_ e: AppNotes.Edit, _ text: String) -> AppNotes.Failure? {
        if case .failure(let f) = AppNotes.apply(e, to: text) { f } else { nil }
    }

    static func appNotesAreRead() {
        let e = entries(sample)
        check(e == [.init(id: "com.apple.mail", notes: ["A", "B"], locked: nil), .init(id: "com.slack.app", notes: [], locked: nil)],
              "text before the first heading, a line that is no note and a heading that is no app are ignored, and an empty section is an entry")
        check(entries("##  com.apple.mail  \n### x.y\n- one\n").map(\.id) == ["com.apple.mail"] && entries("##  com.apple.mail  \n### x.y\n- one\n").first?.notes == ["one"],
              "a heading is trimmed and a third # is no heading")
        let twice = entries("## com.apple.mail\n- A\n## COM.APPLE.MAIL\n- B\n")
        check(twice.count == 1 && twice[0].locked == .twice, "two sections for one app are shown once and can't be edited")
        let many = (1...13).map { "- n\($0)\n" }.joined()
        check(entries("## com.apple.mail\n\(many)").first?.locked == .tooLong, "13 notes are more than Robin reads")
        check(entries("## com.apple.mail\n- \(String(repeating: "x", count: 201))\n").first?.locked == .tooLong, "a note of 201 characters is more than Robin reads")
        check(entries("## com.apple.mail\n- \(String(repeating: "x", count: 200))\n").first?.locked == nil, "200 characters are read")
        let heading = "## com.apple.mail\n"
        check(AppNotes.read(heading + String(repeating: "#", count: 65_536 - 18)).items.count == 1, "a file of exactly 64 KiB is read")
        check(AppNotes.read(heading + String(repeating: "#", count: 65_537 - 18)) == .tooBig && AppNotes.read("") == .entries([]), "a file of one byte more is read as none")
        let twelve = (1...12).map { "- n\($0)\n" }.joined()
        check(entries("## com.apple.mail\n\(twelve)").first?.locked == nil && entries("## com.apple.mail\n\(twelve)").first?.notes.count == 12, "12 notes are read")
        check(AppNotes.notes(of: "- one\n\n  two  \r\n-three\n- \n") == ["one", "two", "-three"], "a note is a line: blank lines go, one leading dash is the user's own bullet")
    }

    static func appNotesAreEdited() {
        let mail = "com.apple.mail"
        check(edited(.set(mail, ["New"], expecting: ["A", "B"]), sample) == "intro\n\n## com.apple.mail\n- New\nstray\n\n## Notes\n- not an app\n\n## com.slack.app\n",
              "a change of one app touches only its notes: text before it, a stray line, other headings and the blank lines stay")
        let off = edited(.set(mail, [], expecting: ["A", "B"]), sample) ?? ""
        check(off == "intro\n\n## com.apple.mail\nstray\n\n## Notes\n- not an app\n\n## com.slack.app\n" && entries(off).first == .init(id: mail, notes: [], locked: nil),
              "no notes keep the heading, which turns off Robin's own")
        check(edited(.set("com.apple.notes", ["n1"], expecting: nil), "x\n") == "x\n\n## com.apple.notes\n- n1\n", "a new app is added at the end, after a blank line")
        check(edited(.set("com.apple.notes", ["n1"], expecting: nil), "x") == "x\n\n## com.apple.notes\n- n1\n", "also after a last line with no ending")
        check(edited(.set("com.apple.notes", ["n1"], expecting: nil), "") == "## com.apple.notes\n- n1\n", "also in an empty file")
        check(edited(.set(mail, ["B"], expecting: ["A"]), "## com.apple.mail\r\n- A\r\n") == "## com.apple.mail\r\n- B\r\n", "line endings of the file stay")
        check(edited(.set("com.apple.notes", ["n1"], expecting: nil), "## com.apple.mail\r\n- A\r\n") == "## com.apple.mail\r\n- A\r\n\r\n## com.apple.notes\r\n- n1\r\n", "and are used for what is added")
        let typed = AppNotes.notes(of: "## second heading\n- real")
        let out = edited(.set(mail, typed, expecting: nil), "") ?? ""
        check(out == "## com.apple.mail\n- ## second heading\n- real\n" && entries(out).map(\.id) == [mail] && entries(out)[0].notes == typed,
              "typed text that looks like a heading is a note and never a new section")
        let gone = edited(.remove(mail, expecting: ["A", "B"]), sample) ?? ""
        check(gone == "intro\n\nstray\n\n## Notes\n- not an app\n\n## com.slack.app\n", "removing an app takes its heading and notes and nothing else")
        check(edited(.remove("com.apple.notes", expecting: []), sample) == sample, "removing what is gone already changes nothing")
        check(refused(.set(mail, ["B"], expecting: ["A"]), sample) == .changed, "a section that is not as it was when the edit began is not written over")
        check(refused(.set(mail, ["B"], expecting: nil), sample) == .changed, "an app that appeared meanwhile is not added a second time")
        check(refused(.set("com.slack.app", ["B"], expecting: ["x"]), sample) == .changed && refused(.remove(mail, expecting: ["A"]), sample) == .changed, "nor removed")
        check(refused(.set(mail, ["B"], expecting: ["A"]), "## com.apple.mail\n- A\n## com.apple.mail\n- A\n") == .twice, "an app that is there twice is left to the user")
    }

    static func appNotesKeepTheLimits() {
        let mail = "com.apple.mail"
        check(refused(.set(mail, (1...13).map { "n\($0)" }, expecting: nil), "") == .tooManyNotes && edited(.set(mail, (1...12).map { "n\($0)" }, expecting: nil), "") != nil, "12 notes at most")
        check(refused(.set(mail, ["ok", String(repeating: "x", count: 201)], expecting: nil), "") == .tooLong(line: 2) && edited(.set(mail, [String(repeating: "x", count: 200)], expecting: nil), "") != nil, "200 characters at most, and the line is named")
        check(refused(.set(mail, ["two\nlines"], expecting: nil), "") == .badLine(line: 1), "a note is one line")
        let sixty = (1...60).map { "## com.example.a\($0)\n" }.joined()
        check(refused(.set("com.example.b", ["x"], expecting: nil), sixty) == .tooManyApps && edited(.set("com.example.a7", ["x"], expecting: []), sixty) != nil, "60 apps at most, and one of them can still change")
        let big = "## com.example.a\n" + String(repeating: "- \(String(repeating: "y", count: 198))\n", count: 320)
        check(big.utf8.count < AppNotes.fileLimit && refused(.set(mail, [String(repeating: "z", count: 200)], expecting: nil), big + String(repeating: "\n", count: 1100)) == .tooBig, "64 KiB at most")
        let blank = { (n: Int) in String(repeating: "\n", count: n) }
        check(edited(.set(mail, [String(repeating: "z", count: 100)], expecting: nil), blank(65_415))?.utf8.count == 65_536, "a result of exactly 64 KiB is written")
        check(refused(.set(mail, [String(repeating: "z", count: 100)], expecting: nil), blank(65_416)) == .tooBig, "and one byte more is not")
        for bad in ["Notes", "com.\u{E1}pple.mail", "com.apple.mail\n## x.y", "", "com apple.mail", "a.b" + String(repeating: "c", count: 160)] {
            check(refused(.set(bad, ["x"], expecting: nil), "") == .notAnID, "\(bad.prefix(14).debugDescription) is no app ID")
        }
    }

    // MARK: the model on temporary files

    @MainActor
    private final class Rig {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-tasks-\(UUID().uuidString)", isDirectory: true)
        let files: RobinFiles
        let model: SettingsModel
        var sent: [[String: Any]] = []

        init(apps: String? = nil, settings: [String: Any]? = nil, installed: [AppNames] = [AppNames(name: "Mail", bundleID: "com.apple.mail"), AppNames(name: "Slack", bundleID: "com.slack.app")],
             state: [String: Any]? = Tests.healthy()) throws {
            files = RobinFiles.standard(["HOME": dir.path], support: dir.appendingPathComponent("support", isDirectory: true))
            try FileManager.default.createDirectory(at: files.apps.deletingLastPathComponent(), withIntermediateDirectories: true)
            if let apps { try Data(apps.utf8).write(to: files.apps) }
            if let settings { try JSONSerialization.data(withJSONObject: settings).write(to: files.settings) }
            model = SettingsModel(files: files)
            model.times = .init(slow: 0.05, saved: 0.4, answer: 0.1, restart: 0.6, lost: 0.1, wordCheck: 0.02, meQuiet: 0.05, signIn: 1, provider: 0.4)
            model.send = { [weak self] in self?.sent.append($0) }
            model.readApps = { installed }
            model.connected()
            if let state { model.receive(state) }
            model.refreshSlow()
            Tests.within { model.installedApps != nil }
        }
        func remove() {
            chmod(files.apps.deletingLastPathComponent().path, 0o700)
            try? FileManager.default.removeItem(at: dir)
        }
        var apps: String? { (try? Data(contentsOf: files.apps)).map { String(decoding: $0, as: UTF8.self) } }
        var settings: [String: Any] { (try? JSONSerialization.jsonObject(with: Data(contentsOf: files.settings))) as? [String: Any] ?? [:] }
        func load() { model.loadApps(); Tests.within { model.apps != nil } }
    }

    private static func openingWritesNothing() throws {
        let r = try Rig()
        defer { r.remove() }
        r.load()
        check(r.model.apps == .missing && r.apps == nil, "a Mac with no apps.md shows none and does not create one")
        let text = "## com.apple.mail\n- keep\n"
        try Data(text.utf8).write(to: r.files.apps)
        let before = try FileManager.default.attributesOfItem(atPath: r.files.apps.path)[.modificationDate] as? Date
        r.model.loadApps()
        check(within { r.model.apps?.items.count == 1 } && r.apps == text, "reading shows the entry")
        r.model.addApp("com.slack.app")
        r.model.changeAppDraft("typed, not saved")
        let after = try FileManager.default.attributesOfItem(atPath: r.files.apps.path)[.modificationDate] as? Date
        check(r.apps == text && after == before, "adding an app and typing write nothing")
        check(r.model.appsToAdd.map(\.bundleID) == ["com.slack.app"] && r.files.apps.path.hasPrefix(r.dir.path), "the apps to add are those with no entry, and the file is in the test's home")
    }

    private static func noteIsWrittenOnlyBySave() throws {
        let r = try Rig()
        defer { r.remove() }
        r.load()
        r.model.addApp("com.apple.mail")
        check(r.model.appDraft?.id == "com.apple.mail" && r.apps == nil, "Add app opens an empty editor and writes no entry, which would turn Robin's own note off")
        r.model.changeAppDraft("- one\n\ntwo")
        r.model.saveApp()
        check(within { r.model.appDraft == nil && r.model.notes[.appNotes] == .saved }, "Save closes the editor and says Saved")
        check(r.apps == "## com.apple.mail\n- one\n- two\n" && r.model.apps?.items.first?.notes == ["one", "two"], "the notes are in the file, one line each, under the heading of the app")
        r.model.addApp("com.slack.app")
        r.model.saveApp()
        check(within { r.model.appDraft == nil } && r.apps == "## com.apple.mail\n- one\n- two\n\n## com.slack.app\n" && r.model.apps?.items.last?.notes == [], "Save with no text is the one way to an entry with no note")
        r.model.addApp("com.apple.mail")
        check(r.model.appDraft?.text == "one\ntwo" && r.model.appDraft?.base == ["one", "two"], "an app that has an entry opens that one")
        r.model.addApp("com.slack.app")
        r.model.editApp("com.slack.app")
        check(r.model.appDraft?.id == "com.apple.mail", "an editor that is open is not replaced by another one: its text would be lost")
        r.model.changeAppDraft(String(repeating: "x", count: 201))
        r.model.saveApp()
        check(r.model.appDraft?.problem == AppNotes.words(.tooLong(line: 1)) && r.apps == "## com.apple.mail\n- one\n- two\n\n## com.slack.app\n", "a note that is too long is not saved, and the editor says which")
    }

    private static func otherTextOfTheFileStays() throws {
        let existing = "intro\n## com.slack.app\n- keep me\nstray\n"
        let r = try Rig(apps: existing)
        defer { r.remove() }
        r.load()
        r.model.addApp("com.apple.mail")
        r.model.changeAppDraft("x")
        r.model.saveApp()
        check(within { r.model.appDraft == nil } && r.apps == existing + "\n## com.apple.mail\n- x\n", "what is in the file stays, byte for byte")
        r.model.editApp("com.slack.app")
        r.model.changeAppDraft("changed")
        r.model.saveApp()
        check(within { r.model.appDraft == nil } && r.apps == "intro\n## com.slack.app\n- changed\nstray\n\n## com.apple.mail\n- x\n", "so does a line that is no note in the section that is changed")
    }

    private static func aSectionChangedMeanwhile() throws {
        let r = try Rig(apps: "## com.apple.mail\n- A\n\n## com.slack.app\n- S\n")
        defer { r.remove() }
        r.load()
        r.model.editApp("com.apple.mail")
        // Somebody else edits another section and this one.
        try Data("## com.apple.mail\n- A\n- Z\n\n## com.slack.app\n- S2\n".utf8).write(to: r.files.apps)
        r.model.changeAppDraft("mine")
        r.model.saveApp()
        check(within { r.model.appDraft?.conflict == true } && r.apps == "## com.apple.mail\n- A\n- Z\n\n## com.slack.app\n- S2\n", "a section that changed is not written over, and what was typed stays")
        check(r.model.appDraft?.text == "mine" && r.model.appDraft?.usable == false, "the editor keeps the text and offers the two answers instead of Save")
        r.model.keepMyApp()
        check(within { r.model.appDraft == nil } && r.apps == "## com.apple.mail\n- mine\n\n## com.slack.app\n- S2\n", "Keep mine writes the text and keeps the change in the other section")
        r.model.editApp("com.slack.app")
        try Data("## com.apple.mail\n- mine\n\n## com.slack.app\n- S2\n\n## com.example.zeta\n- other\n".utf8).write(to: r.files.apps)
        r.model.changeAppDraft("S3")
        r.model.saveApp()
        check(within { r.model.appDraft == nil } && r.apps == "## com.apple.mail\n- mine\n\n## com.slack.app\n- S3\n\n## com.example.zeta\n- other\n", "a change in another section meanwhile does not stop a save and is kept")
        r.model.editApp("com.slack.app")
        try Data("## com.apple.mail\n- mine\n".utf8).write(to: r.files.apps)
        r.model.changeAppDraft("S4")
        r.model.saveApp()
        check(within { r.model.appDraft?.conflict == true }, "a section that is gone is a change too")
        r.model.useAppFile()
        check(r.model.appDraft == nil && r.apps == "## com.apple.mail\n- mine\n" && within { r.model.apps?.items.map(\.id) == ["com.apple.mail"] }, "Use the file drops the text and shows the file")
    }

    private static func removingAnEntryAsks() throws {
        let existing = "intro\n\n## com.apple.mail\n- A\n- B\n\n## com.slack.app\n- S\n"
        let r = try Rig(apps: existing)
        defer { r.remove() }
        r.load()
        r.model.askToRemoveApp("com.apple.mail")
        guard case .removeApp(let id, let name, let n)? = r.model.sheet else { return check(false, "a question comes first") }
        check(id == "com.apple.mail" && name == "Mail" && n == 2 && r.apps == existing, "it names the app and the notes, and nothing is gone yet")
        let q = r.model.sheet?.question
        check(q?.title == "Remove the notes for Mail?" && q?.text.contains("own note for this app, if it has one") == true && q?.text.contains("2 notes are deleted") == true && q?.button == "Remove Mail", "it says that Robin's own note comes back")
        r.model.cancelSheet()
        check(r.model.sheet == nil && r.apps == existing, "Cancel changes nothing")
        r.model.askToRemoveApp("com.apple.mail")
        if let s = r.model.sheet { r.model.confirm(s) }
        check(within { r.model.apps?.items.map(\.id) == ["com.slack.app"] } && r.apps == "intro\n\n\n## com.slack.app\n- S\n", "only that app's heading and notes are gone")
        try Data("## com.slack.app\n- S\n\n## com.apple.mail\n- Z\n".utf8).write(to: r.files.apps)
        r.model.askToRemoveApp("com.slack.app")
        try Data("## com.slack.app\n- S changed\n".utf8).write(to: r.files.apps)
        if let s = r.model.sheet { r.model.confirm(s) }
        check(within { if case .failed? = r.model.notes[.appNotes] { true } else { false } } && r.apps == "## com.slack.app\n- S changed\n", "an entry that changed since the question is not removed")
    }

    private static func filesThatCantBeUsed() throws {
        let big = String(repeating: "# filler\n", count: 8000)
        let r = try Rig(apps: big)
        defer { r.remove() }
        r.load()
        check(r.model.apps == .tooBig, "a file over 64 KiB is said to be too big")
        r.model.addApp("com.apple.mail")
        check(r.model.appDraft == nil && r.model.appsToAdd.count == 2 && !r.model.appsEditable && r.apps == big, "and nothing can be added to it")
        let bad = try Rig()
        defer { bad.remove() }
        let invalid = Data([0x23, 0x23, 0x20, 0xFF, 0xFE, 0x0A])
        try invalid.write(to: bad.files.apps)
        // refreshSlow may already have read the missing file. Wait for the result of reading these bytes.
        bad.model.loadApps()
        check(within { bad.model.apps == .unreadable }, "an invalid UTF-8 file is reported as unreadable")
        bad.model.addApp("com.apple.mail")
        let kept = try Data(contentsOf: bad.files.apps)
        check(bad.model.appDraft == nil && kept == invalid, "an unreadable file cannot be edited")

        let editing = try Rig()
        defer { editing.remove() }
        editing.load()
        editing.model.addApp("com.apple.mail")
        editing.model.changeAppDraft(lantern)
        try invalid.write(to: editing.files.apps)
        editing.model.saveApp()
        check(within {
            guard case .failed? = editing.model.notes[.appNotes] else { return false }
            return editing.model.apps == .unreadable && editing.model.appDraft?.saving == false
        }, "Save reports the newly unreadable file")
        let afterSave = try Data(contentsOf: editing.files.apps)
        check(afterSave == invalid && editing.model.appDraft?.text == lantern, "failed Save keeps both the original bytes and the draft")
        let away = try Rig(state: nil)
        defer { away.remove() }
        away.load()
        away.model.addApp("com.apple.mail")
        away.model.changeAppDraft("no robind needed")
        away.model.saveApp()
        check(within { away.apps == "## com.apple.mail\n- no robind needed\n" }, "a file is written without a connection to robind")
    }

    /// The file is missing at the first read and cannot be read at the last check before the write. That is not "still missing":
    /// nothing is written, and the bytes that appeared stay.
    private static func aMissingFileThatTurnsUnreadableBeforeTheLastCheck() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("robin-tasks-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("apps.md")
        let invalid = Data([0x23, 0x23, 0x20, 0xFF, 0xFE, 0x0A])
        var reads = 0
        let r = SettingsModel.writeApps(.set("com.apple.mail", [lantern], expecting: nil), to: url) { u in
            reads += 1
            if reads == 2 { try invalid.write(to: u) }
            return try SettingsFile.text(u)
        }
        check({ if case .unreadable = r { true } else { false } }(), "a file that cannot be read at the last check is reported as unreadable, not as still missing")
        check(reads == 2, "the file is read at the start and again before the write, and not after")
        check((try? Data(contentsOf: url)) == invalid, "the bytes that appeared are kept")
        check(try FileManager.default.contentsOfDirectory(atPath: dir.path) == ["apps.md"], "no temporary file is left")

        // A first read that fails while the file is there, and a last check that finds it readable again: not an empty file.
        let kept = Data("## com.slack.app\n- S\n".utf8)
        try kept.write(to: url)
        var tries = 0
        let again = SettingsModel.writeApps(.set("com.apple.mail", [lantern], expecting: nil), to: url) { u in
            tries += 1
            if tries == 1 { throw POSIXError(.EACCES) }
            return try SettingsFile.text(u)
        }
        check({ if case .unreadable = again { true } else { false } }(), "a first read that fails is reported as unreadable, not as an empty file")
        check((try? Data(contentsOf: url)) == kept, "and the file is not written over")
    }

    private static func aFailedWriteKeepsTheText() throws {
        let r = try Rig()
        defer { r.remove() }
        r.load()
        r.model.addApp("com.apple.mail")
        r.model.changeAppDraft(lantern)
        chmod(r.files.apps.deletingLastPathComponent().path, 0o500)
        r.model.saveApp()
        check(within { if case .failed(let why, _)? = r.model.notes[.appNotes] { why == "Not saved. Robin can\u{2019}t write to apps.md." } else { false } }, "the row says that it can't write")
        check(r.model.appDraft?.text == lantern && r.model.appDraft?.saving == false && r.apps == nil && r.model.notes[.appNotes] != .saved, "the text is still there, and nothing says Saved")
        chmod(r.files.apps.deletingLastPathComponent().path, 0o700)
        r.model.tryAgain(.appNotes)
        check(within { r.apps == "## com.apple.mail\n- \(lantern)\n" && r.model.appDraft == nil }, "Try again writes it")
    }

    // MARK: model rows

    private static func withChoices(_ f: (inout [String: Any]) -> Void = { _ in }) -> [String: Any] {
        change(healthy()) { s in
            var c = s["choices"] as? [[String: Any]] ?? []
            c += [["value": "claude/haiku", "name": "Haiku", "note": "", "group": "Claude", "ready": true, "why": NSNull(), "roles": ["hands", "answers"]],
                  ["value": "claude/sonnet", "name": "Sonnet", "note": "", "group": "Claude", "ready": true, "why": NSNull(), "roles": ["hands", "answers", "drawing"]],
                  ["value": "ollama/llama", "name": "llama", "note": "", "group": "Ollama", "ready": true, "why": NSNull(), "roles": ["hands", "answers", "drawing"]]]
            s["choices"] = c
            f(&s)
        }
    }

    private static func models(_ s: inout [String: Any], _ role: String, _ f: (inout [String: Any]) -> Void) {
        var m = s["models"] as? [String: Any] ?? [:], one = m[role] as? [String: Any] ?? [:]
        f(&one)
        m[role] = one
        s["models"] = m
    }

    private static func modelRowsFollowRobind() throws {
        let r = try Rig(state: withChoices())
        defer { r.remove() }
        let m = r.model
        check(m.modelRole(.hands).rows.map(\.name) == ["Automatic", "Opus", "GPT", "Haiku", "Sonnet", "llama"], "tasks take every row that lists hands")
        check(m.modelRole(.answers).rows.map(\.name) == ["Automatic", "Opus", "Haiku", "Sonnet", "llama"], "answers do not take GPT, which robind lists for tasks only")
        check(m.modelRole(.drawing).rows.map(\.name) == ["Automatic", "Sonnet", "llama"], "drawing takes only what is listed for it")
        let opus = m.modelRole(.answers).rows[1]
        check(!opus.ready && TasksTab.menuTitle(opus) == "Opus \u{00B7} Claude is signed out", "a model that can't be picked says why in the menu")
        check(m.modelRole(.answers).sub == "Answers questions about the screen, and runs lessons and ambient help. Next answer uses gpt-6.1-terra." && m.modelRole(.answers).enabled, "a row says what its next request uses")
        check(m.modelRole(.drawing).sub.hasSuffix("No model is ready for this."), "and when none can be asked")
        check(m.problem(.modelDrawing) == "settings.json has a model here that Robin can\u{2019}t use, so it ignores it.", "a bad pick is called a model, not a voice")
        check(m.modelRole(.hands).sub.hasSuffix("Next task uses Sonnet.") && m.modelRole(.hands).picked == "claude/sonnet", "tasks show their pick")
        m.receive(withChoices { models(&$0, "hands") { $0["active"] = "claude/haiku" } })
        check(m.modelRole(.hands).sub.hasSuffix("Next task uses Haiku.") && !m.modelRole(.hands).sub.contains("keeps"), "no task runs, so nothing is kept: the next one uses what robind names")
        m.receive(withChoices())

        var running = withChoices { s in
            models(&s, "hands") { $0["active"] = "claude/haiku"; $0["value"] = "claude/sonnet" }
            s["work"] = ["busy": true, "jobs": []] as [String: Any]
        }
        m.receive(running)
        check(m.modelRole(.hands).sub.hasSuffix("The task now running keeps Haiku. Sonnet starts with the next task."), "a task that runs keeps its model and the row says what the next one uses")
        running = withChoices { models(&$0, "answers") { $0["source"] = "env"; $0["active"] = "claude/haiku"; $0["value"] = "claude/haiku" } }
        m.receive(running)
        let env = m.modelRole(.answers)
        check(env.fixedBy == "ROBIN_BRAIN" && !env.enabled && env.shown == "Haiku" && env.sub == "Running Haiku. Set by ROBIN_BRAIN, so it can\u{2019}t change here." && m.modelRole(.hands).enabled,
              "a variable shows the model that runs and dims only its own role")
        m.receive(withChoices { var b = ($0["settings"] as! [String: Any]); b["brain"] = ["value": "claude", "source": "env", "problem": NSNull()] as [String: Any]; $0["settings"] = b })
        check(!m.modelRole(.answers).enabled && !m.modelRole(.drawing).enabled && m.modelRole(.hands).enabled, "ROBIN_BRAIN holds answers and drawing, not tasks")
        m.receive(change(healthy()) { $0["models"] = nil; $0["choices"] = nil })
        check(m.modelRole(.hands).rows.isEmpty && !m.modelRole(.hands).enabled && m.modelRole(.hands).sub == "This version of Robin\u{2019}s helper can\u{2019}t pick a model.", "an older robind has no models to pick")
        let none = try Rig(state: nil)
        defer { none.remove() }
        check(!none.model.modelRole(.answers).enabled && !none.model.live && none.model.taskLocked(.maxSteps), "without robind nothing can be picked or changed")
    }

    private static func picksKeepOtherSettings() throws {
        let before: [String: Any] = ["providers": ["custom": ["base_url": "http://localhost:1"]], "speech_pause_ms": 900, "model_hands": "claude/haiku", "future_key": [1, 2]]
        let r = try Rig(settings: before, state: withChoices())
        defer { r.remove() }
        r.model.pickModel(.answers, "claude/opus")
        check(within { r.settings["model_answers"] as? String == "claude/opus" }, "an answer model is the flat key model_answers")
        let s = r.settings
        check(s["model_hands"] as? String == "claude/haiku" && s["model_drawing"] == nil && s["speech_pause_ms"] as? Int == 900 && (s["future_key"] as? [Int]) == [1, 2]
              && ((s["providers"] as? [String: Any])?["custom"] as? [String: String])?["base_url"] == "http://localhost:1", "no other role and no other key changes")
        r.model.pickModel(.drawing, "claude/sonnet")
        r.model.pickModel(.answers, nil)
        check(within { r.settings["model_drawing"] as? String == "claude/sonnet" && r.settings["model_answers"] is NSNull }, "Automatic is null, and a second pick keeps the first")
        check(r.settings["model_hands"] as? String == "claude/haiku", "tasks stay as they were")
        r.model.set(.instantCommands, .bool(false))
        r.model.set(.screenshotWidth, .number(1568))
        check(within { r.settings["instant_commands"] as? Bool == false && r.settings["screenshot_width"] as? Int == 1568 && r.settings["model_drawing"] as? String == "claude/sonnet" }, "a switch and a width are written as they are, beside the rest")
    }

    static func plannerPreviewFollowsSavedAndActiveChoices() throws {
        let r = try Rig(settings: ["future_key": 42])
        defer { try? FileManager.default.removeItem(at: r.dir) }
        let m = r.model
        let original = try Data(contentsOf: r.files.settings)
        let wire = URL(fileURLWithPath: "crates/robind/tests/fixtures/settings_state.json")
        let newDaemon = try SettingsState.decode(Data(contentsOf: wire))
        check(newDaemon.handsPlanner?.saved.value == true && newDaemon.handsPlanner?.active == false,
              "Swift reads the planner state written by the Rust wire fixture")
        func state(saved: Bool, active: Bool, overridden: Bool = false, reply: Int? = nil) -> [String: Any] {
            change(healthy()) { message in
                message["reply_to"] = reply
                message["hands_planner"] = [
                    "saved": ["value": saved, "source": "file", "problem": NSNull()] as [String: Any],
                    "active": active, "overridden": overridden
                ]
                message["settings_file"] = ["state": "ok", "in_use": "file",
                                            "rev": (try? SettingsFile.read(r.files.settings).rev) ?? ""]
            }
        }
        func reloadID() -> Int? { r.sent.last { $0["type"] as? String == "settings_reload" }?["id"] as? Int }

        check(m.plannerPreviewStatus == nil && !m.plannerPreviewEditable, "an older daemon has no preview control")
        m.set(.plannerPreview, .bool(true))
        m.receive(state(saved: false, active: false, overridden: true))
        check(!m.plannerPreviewEditable, "an environment override locks the preview")
        m.set(.plannerPreview, .bool(true))
        m.receive(state(saved: false, active: false))
        m.set(.plannerPreview, .text("true"))
        m.set(.plannerPreview, .bool(true), bySpeech: true)
        check(m.plannerPreviewEditable && m.notes[.plannerPreview] == nil && (try? Data(contentsOf: r.files.settings)) == original,
              "a supported preview accepts only boolean changes made in Settings")

        m.set(.plannerPreview, .bool(true))
        check(!m.plannerPreviewEditable && m.state?.handsPlanner?.saved.value == false, "the switch shows the confirmed choice during a save")
        guard within(3, { reloadID() != nil }), let optIn = reloadID() else { return check(false, "the opt-in asks the daemon to reload") }
        check(r.settings["planner_preview"] as? Bool == true && r.settings["future_key"] as? Int == 42, "the opt-in writes one key")
        m.receive(state(saved: true, active: false, reply: optIn))
        check(within { m.notes[.plannerPreview] == .saved } && m.plannerPreviewStatus?.contains("Restart Robin to turn it on.") == true,
              "after confirmation the saved choice is on and the running preview is off")

        m.disconnected()
        m.connected()
        check(!m.plannerPreviewEditable, "the old daemon state cannot authorize a write on a new connection")
        m.receive(state(saved: true, active: true))
        check(m.plannerPreviewEditable && m.plannerPreviewStatus?.contains("The preview is on.") == true, "restart activates the saved opt-in")

        let savedBytes = try Data(contentsOf: r.files.settings)
        let sync = SettingsFile.sync
        defer { SettingsFile.sync = sync }
        SettingsFile.sync = { _ in errno = EIO; return -1 }
        m.set(.plannerPreview, .bool(false))
        check(within { m.fault(.plannerPreview)?.hasPrefix("Not saved.") == true }, "a failed opt-out reports the failure")
        check((try? Data(contentsOf: r.files.settings)) == savedBytes && reloadID() == optIn &&
              m.state?.handsPlanner?.saved.value == true && m.state?.handsPlanner?.active == true,
              "a failed save keeps both the saved choice and the running preview")
        SettingsFile.sync = sync
        m.tryAgain(.plannerPreview)
        guard within(3, { reloadID() != optIn }), let optOut = reloadID() else { return check(false, "retry saves the opt-out") }
        m.receive(state(saved: false, active: true, reply: optOut))
        check(within { m.notes[.plannerPreview] == .saved } && r.settings["planner_preview"] as? Bool == false &&
              m.plannerPreviewStatus?.contains("Restart Robin to turn it off.") == true, "the opt-out saves without interrupting the running preview")
        m.connected()
        m.receive(state(saved: false, active: false))
        check(m.plannerPreviewStatus?.contains("The preview is off.") == true && m.plannerPreviewEditable,
              "restart applies the saved opt-out")
    }

    private static func fallbackAndSmallRows() {
        let rig = try? Rig(state: withChoices { s in
            models(&s, "hands") { $0["value"] = "ollama/llama" }
            s["providers"] = [["id": "lan", "state": "ready", "has_key": false, "origin": "http://192.168.1.4:1", "approved": true, "where": "network", "tested": false],
                              ["id": "gemini", "state": "ready", "has_key": true, "origin": "https://x.example", "approved": true, "where": "internet", "tested": false]]
        })
        guard let r = rig else { return check(false, "the rows of settings need a rig") }
        defer { r.remove() }
        let m = r.model
        check(m.atAddressOfOwn("ollama/llama") && m.atAddressOfOwn("lmstudio/x") && m.atAddressOfOwn("custom/y") && m.atAddressOfOwn("custom-openai/z"), "the providers that take an address are the user's own")
        check(m.atAddressOfOwn("lan/m") && !m.atAddressOfOwn("gemini/m") && !m.atAddressOfOwn("claude/sonnet") && !m.atAddressOfOwn(nil), "so is any address on this Mac or the network, and no internet one")
        check(m.modelRole(.hands).picked == "ollama/llama", "tasks are at an address of the user's own")
        check(m.taskLocked(.modelFallback) == false && m.taskNote(.maxSteps, "n") == "n", "the fallback switch is free to change")
        // Keys that robind does not report, or sets by variable, can't be changed.
        m.receive(withChoices { s in
            var v = s["settings"] as! [String: Any]
            v["pointer_speed"] = nil
            v["max_steps"] = ["value": 40, "source": "env", "problem": NSNull()] as [String: Any]
            v["effort"] = ["value": "auto", "source": "file", "problem": "value"] as [String: Any]
            s["settings"] = v
        })
        check(m.taskLocked(.pointerSpeed) && m.taskNote(.pointerSpeed, "n") == "This version of Robin\u{2019}s helper doesn\u{2019}t have this setting.", "a key an older robind does not report is dimmed and says so")
        check(m.taskLocked(.maxSteps) && m.taskNote(.maxSteps, "n") == "Set by an environment variable, so it can\u{2019}t change here.", "a key that a variable sets can't be changed")
        check(m.problem(.effort) == "settings.json has a value here that Robin can\u{2019}t use, so it uses the standard value.", "a bad text value is not called a voice")
        check(TasksTab.widthRow(screenshots: "never").off && !TasksTab.widthRow(screenshots: "auto").off && !TasksTab.widthRow(screenshots: nil).off, "the width is dimmed while screenshots are Never")
        check(TasksTab.widthChoices == [1024, 1280, 1568] && TasksTab.screenshotChoices.map(\.value) == ["auto", "always", "never"]
              && TasksTab.pointerChoices.map(\.value) == ["instant", "fast", "balanced", "slow"] && TasksTab.effortChoices.map(\.value) == ["auto", "low", "medium", "high"], "the choices are the values robind takes")
        check(r.model.isOn(.instantCommands) && !r.model.isOn(.keepDrawings) && r.model.text(.screenshots) == "auto" && r.model.number(.screenshotWidth) == 1280, "the defaults are those of the protocol")
    }
}
