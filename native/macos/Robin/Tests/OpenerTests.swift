import Foundation

// What a task may open by itself, and what comes back so that robind asks. Nothing is opened here.

extension Tests {
    static func openerTests() {
        aLinkOpensOrIsAskedAbout()
        aFileIsJudgedByWhatItIs()
    }

    /// An action through the hands, with what was opened.
    private static func opened(_ r: HandsRig, _ action: [String: Any], app: String? = "com.apple.TextEdit") -> (String?, [URL]) {
        final class Seen { var urls: [URL] = [] }
        let seen = Seen()
        r.hands.actions.opener = Opener(open: { seen.urls.append($0); return true }, app: { _ in app })
        return (r.act(action)["error"] as? String, seen.urls)
    }

    static func aLinkOpensOrIsAskedAbout() {
        let r = HandsRig()
        for u in ["https://example.com/a?b=c", "mailto:dana@example.com?subject=Hi", "http://localhost:3000/", "http://app.localhost", "HTTP://127.0.0.1:8080", "http://192.168.1.20/admin",
                  "http://10.0.0.4", "http://172.31.0.1", "http://[::1]:5173/", "http://[fd12::1]/", "http://[::ffff:192.168.0.2]/"] {
            let (e, urls) = opened(r, ["kind": "open_url", "url": u])
            check(e == nil && urls.map(\.absoluteString) == [u], "\(u) opens: \(e ?? "")")
        }
        for u in ["http://example.com", "http://localhost@example.com/", "http://localhost.example.com", "http://172.32.0.1", "http://8.8.8.8", "http://[2001:db8::1]/", "ftp://example.com",
                  "file:///Applications/Calculator.app", "zoommtg://join", "javascript:alert(1)", "https:///nohost"] {
            check(opened(r, ["kind": "open_url", "url": u]) == ("needs_ok", []), "\(u) is asked about first")
        }
        check(opened(r, ["kind": "open_url", "url": "zoommtg://join", "asked": true]).1.count == 1, "and opens after the OK")
        for asked in [false, true] {
            let (e, urls) = opened(r, ["kind": "open_url", "url": "Codex://new?prompt=hi", "asked": asked])
            check(e == "refused" && urls.isEmpty, "a link into the Codex app never opens from a task")
        }
    }

    static func aFileIsJudgedByWhatItIs() {
        let r = HandsRig(), fm = FileManager.default, dir = fm.temporaryDirectory.appendingPathComponent("opener-\(UUID().uuidString)").resolvingSymlinksInPath()
        try! fm.createDirectory(at: dir.appendingPathComponent("Letters"), withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: dir) }
        func file(_ name: String, _ text: String, program: Bool = false) -> String {
            let u = dir.appendingPathComponent(name)
            try! Data(text.utf8).write(to: u)
            if program { try! fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: u.path) }
            return u.path
        }
        func link(_ name: String, to path: String) -> String {
            let u = dir.appendingPathComponent(name)
            try! fm.createSymbolicLink(atPath: u.path, withDestinationPath: path)
            return u.path
        }
        let letter = file("letter.txt", "Dear Dana"), script = file("notes.txt", "echo hi", program: true)
        let app = dir.appendingPathComponent("Report.app/Contents/MacOS")
        try! fm.createDirectory(at: app, withIntermediateDirectories: true)
        let bundle = dir.appendingPathComponent("Report.app").path
        for (path, real) in [(letter, letter), (dir.appendingPathComponent("Letters").path, dir.appendingPathComponent("Letters").path), (file("plan.pdf", "%PDF-1.4", program: true), dir.appendingPathComponent("plan.pdf").path),
                             (link("today", to: letter), letter)] {
            let (e, urls) = opened(r, ["kind": "open_path", "path": path])
            check(e == nil && urls.map(\.path) == [real], "\((path as NSString).lastPathComponent) opens: \(e ?? "")")
        }
        for path in [script, file("read.txt", "#!/bin/sh\necho hi"), file("photo.png", "\u{7f}"), file("run.command", "echo hi"), file("tool.py", "print(1)"), file("disk.dmg", "x"), file("setup.pkg", "x"),
                     file("place.webloc", "x"), file("unknown.qqq", "x"), file("bare", "x"), bundle, link("picture.png", to: bundle), link("poem.txt", to: script)] {
            let name = (path as NSString).lastPathComponent
            if name == "photo.png" { try! Data([0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1]).write(to: URL(fileURLWithPath: path)) }
            check(opened(r, ["kind": "open_path", "path": path]) == ("needs_ok", []), "\(name) is asked about first")
        }
        check(opened(r, ["kind": "open_path", "path": letter], app: "com.apple.Terminal") == ("needs_ok", []), "so is a text that a program which runs things would get")
        check(opened(r, ["kind": "open_path", "path": script, "asked": true]).1.map(\.path) == [script], "after the OK it opens")
        for path in [dir.path + "/gone.txt", "letter.txt", ""] { check(opened(r, ["kind": "open_path", "path": path, "asked": true]) == ("no such file", []), "\(path.suffix(10)): there is none") }
    }
}
