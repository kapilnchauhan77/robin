import AppKit
import SwiftUI

@main
@MainActor
struct OpenShortcutPresetTests {
    static func main() async throws {
        guard let files = RobinFiles.test() else { throw Failure("fixture-home") }
        let fixture = try Fixture(files: files)
        let args = CommandLine.arguments.dropFirst()
        if args.count == 2, args.first == "--offscreen", let path = args.last {
            try fixture.render(to: URL(fileURLWithPath: path, isDirectory: true))
        } else {
            try check(args.isEmpty, "fixture-arguments")
            try await selection(fixture)
            print("open-shortcut-presets passed")
        }
    }

    private static func selection(_ fixture: Fixture) async throws {
        let model = fixture.model
        let open = fixture.open
        let hold = fixture.hold
        try check(open.recorder.presets?.picked == "ctrl+alt+space", "launch-default")
        try check(!FileManager.default.fileExists(atPath: fixture.files.settings.path), "launch-no-write")

        try fixture.seed(["shortcut": "alt+f8", "talk_key": "ctrl+f2"])
        let before = try Data(contentsOf: fixture.files.settings)
        guard let menu = open.recorder.presets else { throw Failure("open-preset-menu") }
        let choices = menu.choices.compactMap(\.value)
        try check(choices == ["ctrl+alt+space", "ctrl+space", "alt+space", "cmd+shift+space"], "four-presets")
        try check(menu.picked == nil && menu.choices.count == choices.count, "custom-has-no-checkmark")
        try check(open.recorder.shown == "⌥F8" && hold.recorder.presets == nil, "recorder-and-hold")
        try check(fixture.attempts.isEmpty && fixture.reloads == 0, "menu-no-registration-or-reload")
        try check(try Data(contentsOf: fixture.files.settings) == before, "menu-no-write")

        menu.pick(choices[1])
        try await fixture.saved(.shortcut)
        try check(fixture.attempts == ["shortcut:ctrl+space"] && fixture.reloads == 1, "selection-registers-and-reloads-once")
        try check(try fixture.read() == ["shortcut": "ctrl+space", "talk_key": "ctrl+f2"], "selection-saves-only-open")
        try check(open.recorder.presets?.picked == "ctrl+space", "selection-checked-after-save")

        let unavailable = choices[2]
        fixture.unavailable = unavailable
        menu.pick(unavailable)
        try check(model.fault(.shortcut) == Fixture.refusal, "unavailable-reports-refusal")
        try check(fixture.attempts.last == "shortcut:alt+space" && fixture.reloads == 1, "refusal-does-not-reload")
        try check(try fixture.read() == ["shortcut": "ctrl+space", "talk_key": "ctrl+f2"], "refusal-keeps-file")
        try check(open.recorder.presets?.picked == "ctrl+space", "refusal-keeps-current-checkmark")

        fixture.unavailable = nil
        model.tryAgain(.shortcut)
        try await fixture.saved(.shortcut)
        try check(try fixture.read()["shortcut"] == unavailable, "retry-saves-refused-choice")

        open.recorder.record("cmd+f6")
        try await fixture.saved(.shortcut)
        try check(open.recorder.shown == "⌘F6" && open.recorder.presets?.picked == nil, "custom-recording-still-works")
        hold.recorder.record("ctrl+shift+f7")
        try await fixture.saved(.talkKey)
        try check(try fixture.read() == ["shortcut": "cmd+f6", "talk_key": "ctrl+shift+f7"], "hold-recording-only-changes-hold")

        // The wire parser accepts the same modifiers in any order.
        try fixture.seed(["shortcut": "SHIFT+CMD+SPACE", "talk_key": "ctrl+shift+f7"])
        try check(open.recorder.presets?.picked == "cmd+shift+space", "equivalent-shortcut-checked")
        try fixture.seed(["shortcut": "", "talk_key": "ctrl+shift+f7"])
        try check(open.recorder.presets?.picked == nil && open.recorder.shown == "Not set", "cleared-shortcut")
    }

    private static func check(_ condition: Bool, _ id: String) throws {
        if !condition { throw Failure(id) }
    }

    private struct Failure: Error { var id: String; init(_ id: String) { self.id = id } }

    @MainActor
    private final class Fixture {
        static let refusal = "Another app uses these keys."
        let files: RobinFiles
        let model: SettingsModel
        let wire: [String: Any]
        var attempts: [String] = []
        var reloads = 0
        var unavailable: String?

        var open: KeyRow {
            KeyRow(model: model, key: .shortcut, row: .shortcut, title: "Open Robin with",
                   sub: "Opens the command bar where you type. Press it again to close.")
        }
        var hold: KeyRow {
            KeyRow(model: model, key: .talkKey, row: .talkKey, title: "Hold to talk", sub: "Hold these keys and talk. Robin needs no name.")
        }

        init(files: RobinFiles) throws {
            self.files = files
            let url = URL(fileURLWithPath: "crates/robind/tests/fixtures/settings_state.json")
            guard let wire = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any] else {
                throw Failure("wire-fixture")
            }
            self.wire = wire
            let language = VoiceLanguageController(tongues: Tongues(), models: NoSpeechModels(), systemLanguage: "en")
            model = SettingsModel(files: files, language: language)
            model.readPermissions = { _ in Permissions(mic: .allowed) }
            model.tryKey = { [weak self] key, text in
                guard let self else { return false }
                attempts.append("\(key.rawValue):\(text)")
                guard text == unavailable else { return true }
                model.keyRefused(key, Self.refusal, text: text)
                return false
            }
            model.send = { [weak self] message in
                guard let self, message["type"] as? String == "settings_reload", let id = message["id"] as? Int else { return }
                reloads += 1
                try? report(id)
            }
            model.connected()
        }

        func read() throws -> [String: String] {
            guard let values = try SettingsFile.read(files.settings).json as? [String: String] else { throw Failure("fixture-read") }
            return values
        }

        func seed(_ values: [String: String]) throws {
            try JSONSerialization.data(withJSONObject: values).write(to: files.settings)
            try report(nil)
        }

        private func report(_ reply: Int?) throws {
            let file = try SettingsFile.read(files.settings)
            var state = wire
            guard var settings = state["settings"] as? [String: Any] else { throw Failure("wire-settings") }
            for (key, value) in file.json {
                settings[key] = ["value": value, "source": "file", "problem": NSNull()]
            }
            state["settings"] = settings
            state["english_locales"] = nil
            state["settings_file"] = ["state": "ok", "in_use": "file", "rev": file.rev]
            state["reply_to"] = reply
            model.receive(state)
            try check(model.live, "fixture-connected")
        }

        func saved(_ row: RowID) async throws {
            let deadline = ContinuousClock.now + .seconds(3)
            while model.notes[row] != .saved && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(10))
            }
            try check(model.notes[row] == .saved, "save-confirmation-\(row)")
        }

        func render(to dir: URL) throws {
            try seed(["shortcut": "cmd+shift+space", "talk_key": "ctrl+f2"])
            for (name, color, appearance) in [("light", ColorScheme.light, NSAppearance.Name.aqua),
                                              ("dark", ColorScheme.dark, NSAppearance.Name.darkAqua)] {
                let view = NSHostingView(rootView: SettingsGroup {
                    open
                    hold
                }
                .padding(20)
                .frame(width: 480)
                .background(Look.back)
                .environment(\.colorScheme, color))
                view.appearance = NSAppearance(named: appearance)
                view.setFrameSize(NSSize(width: 480, height: view.fittingSize.height))
                view.layoutSubtreeIfNeeded()
                guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { throw Failure("offscreen-bitmap") }
                view.cacheDisplay(in: view.bounds, to: bitmap)
                guard let png = bitmap.representation(using: .png, properties: [:]) else { throw Failure("offscreen-png") }
                try png.write(to: dir.appendingPathComponent("open-shortcut-presets-\(name).png"), options: .withoutOverwriting)
            }
        }
    }
}
