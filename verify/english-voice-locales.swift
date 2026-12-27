import Foundation

@MainActor
private final class Listener: LanguageListener {
    var requests: [String?] = []
    func listen(in locale: String?) { requests.append(locale) }
}

private actor InstalledEnglish: SpeechModels {
    private(set) var probes: [String] = []
    private(set) var installs: [String] = []
    func installed(_ locale: String) async -> Bool { locale == "en-US" || locale == "en-GB" }
    func install(_ locale: String, progress: @escaping @Sendable (Double) -> Void) async throws {
        installs.append(locale)
        throw SpeechModelUnavailable()
    }
    func probe(_ locale: String) async throws {
        guard await installed(locale) else { throw SpeechModelUnavailable() }
        probes.append(locale)
    }
    func reserve(_ locale: String) async -> Bool { await installed(locale) }
    func release(_ locale: String) async {}
}

private final class LocalRecognizer: LegacySpeechRecognizer {
    let locale: Locale
    let ready = true

    init(_ locale: String) { self.locale = Locale(identifier: locale) }

    func capture(context: [String], result: @escaping @Sendable (String, Bool, LegacySpeechFailure?) -> Void) -> any LegacySpeechCapture {
        fatalError("The isolated locale tests provide no audio.")
    }
}

@MainActor
private final class SettingsJourney {
    let fixture: [String: Any]
    let file: URL
    let language: VoiceLanguageController
    let model: SettingsModel
    let listener = Listener()
    let models = InstalledEnglish()
    var lastSpeech: [String: String] = [:]

    init(root: URL, fixture: [String: Any]) {
        self.fixture = fixture
        file = root.appendingPathComponent("settings.json")
        language = VoiceLanguageController(tongues: Tongues(), models: models, systemLanguage: "en")
        model = SettingsModel(files: .test(["ROBIN_SETTINGS": file.path]), language: language)
        language.listener = listener
        language.send = { [weak self] in self?.lastSpeech = $0 as? [String: String] ?? [:] }
        model.valuesChanged = { [weak model] in _ = model?.followVoiceLanguage() }
        model.send = { [weak self] message in
            guard message["type"] as? String == "settings_reload", let self,
                  let bytes = try? Data(contentsOf: self.file),
                  let values = (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any] else { return }
            var state = self.state(values["voice_language"] as? String)
            state["reply_to"] = message["id"]
            state["settings_file"] = ["state": "ok", "in_use": "file", "rev": SettingsFile.rev(bytes)]
            self.model.receive(state)
        }
    }

    func state(_ value: String?, announced: Any? = ["en-US", "en-GB"]) -> [String: Any] {
        var frame = fixture
        frame["english_locales"] = announced
        var values = frame["settings"] as? [String: Any] ?? [:]
        values["voice_language"] = ["value": (value as Any?) ?? NSNull(), "source": "file"]
        frame["settings"] = values
        return frame
    }

    func until(_ label: String, _ condition: () -> Bool) async {
        for _ in 0..<300 where !condition() { try? await Task.sleep(for: .milliseconds(5)) }
        LangTests.check(condition(), label)
    }

    func run() async throws {
        model.receive(state("en-GB"))
        LangTests.check(listener.requests == ["en-GB"] && lastSpeech["wanted"] == "en-GB", "the initial settings state sets the listener's exact locale")
        language.recogniser(running: "en-GB", why: nil)
        LangTests.check(lastSpeech == ["type": "speech", "lang": "en-GB", "wanted": "en-GB"], "an exact match has the settled three-field speech frame")
        model.receive(state(nil))
        LangTests.check(listener.requests.last == .some(nil), "an external file edit restores regional English")
        language.recogniser(running: "en-US", why: nil)

        model.receive(state(nil, announced: ["EN_gb", "en-GB", "en-US", "en-CA", "fr-FR"]))
        LangTests.check(language.choices.map(\.value) == [nil, "system", "en-US", "en-GB"], "wire capability is normalized, restricted, ordered and deduplicated")
        for bad in ["en-CA", "en-GB-extra", "fr-FR"] {
            model.receive(state(bad, announced: [bad, "en-US"]))
            language.pick(bad)
            LangTests.check(language.wantedLocale == nil && !language.choices.contains { $0.value == bad }, "an unsupported file or picker value selects regional English")
        }
        model.receive(state("en-GB", announced: ["en-US"]))
        LangTests.check(language.wantedLocale == nil && language.choices.map(\.value) == [nil, "system", "en-US"], "a valid but unannounced variant is refused")
        model.receive(state("en-GB", announced: true))
        LangTests.check(language.selected == "en-GB" && language.choices.map(\.value) == [nil], "a malformed capability leaves the rest of the frame usable")
        model.receive(state(nil, announced: nil))
        LangTests.check(language.choices.map(\.value) == [nil], "an older daemon leaves the original choices")
        model.receive(state(nil))

        try Data("invalid settings".utf8).write(to: file)
        language.pick("EN_gb")
        await until("the failed write restores the confirmed listener choice") {
            model.fault(.voiceLanguage) != nil && language.selected == nil && listener.requests.last == .some(nil)
        }
        LangTests.check(lastSpeech["wanted"] == "en-US", "save failure restores the prior wanted locale")
        try Data("{}".utf8).write(to: file)
        model.tryAgain(.voiceLanguage)
        await until("a repaired settings file permits the exact choice") {
            let bytes = try? Data(contentsOf: self.file)
            let values = bytes.flatMap { (try? JSONSerialization.jsonObject(with: $0)) as? [String: String] }
            return values == ["voice_language": "en-GB"] && self.model.notes[.voiceLanguage] == .saved
        }
        let probes = await models.probes
        let installs = await models.installs
        LangTests.check(probes == ["en-GB"] && installs.isEmpty, "the picker probes the installed exact variant without downloading")
        try Data(#"{"voice_language":"en-US"}"#.utf8).write(to: file)
        await model.reloadExternalVoiceChoice()
        LangTests.check(listener.requests.last == .some("en-US") && lastSpeech["wanted"] == "en-US",
                        "a file edit while Settings is closed reaches the listener through the daemon")
    }

    func legacyListener() async {
        let uk = LocalRecognizer("en-GB")
        let us = LocalRecognizer("en-US")
        var availableUK = true
        let ears = Ears(daemon: Daemon(), audioFile: nil, usesLegacy: true, legacyRecognizerFor: { locale in
            switch locale {
            case "en-GB": availableUK ? uk : nil
            case "en-US": us
            default: nil
            }
        }, injectedLegacyInput: {})
        language.listener = ears
        var announced: [String] = []
        ears.onLanguage = { [weak language] locale, why in
            MainActor.assumeIsolated {
                if !locale.isEmpty { announced.append(locale) }
                language?.recogniser(running: locale, why: why)
            }
        }
        // Set a fresh choice so the new listener gets a request before starting.
        model.receive(state(nil))
        model.receive(state("en-GB"))
        ears.enableLegacySpeech(true)
        ears.start()
        await until("the real legacy selection path starts the exact fake recognizer") {
            self.lastSpeech["lang"] == "en-GB" && self.lastSpeech["wanted"] == "en-GB"
        }
        availableUK = false
        ears.enableLegacySpeech(true)
        await until("reselection discloses the available US fallback") {
            self.lastSpeech["lang"] == "en-US" && self.lastSpeech["wanted"] == "en-GB"
        }
        availableUK = true
        language.retry()
        await until("retry starts the restored UK recognizer") {
            self.lastSpeech["lang"] == "en-GB" && self.lastSpeech["wanted"] == "en-GB" && self.language.row == .ready
        }

        let alreadyAnnounced = announced.count
        // Both starts queue their main-thread callback before either callback can run.
        model.receive(state("en-US"))
        model.receive(state("en-GB"))
        await until("switching back announces a fresh UK start") {
            announced.count > alreadyAnnounced && self.lastSpeech["lang"] == "en-GB"
        }
        LangTests.check(Array(announced.dropFirst(alreadyAnnounced)) == ["en-GB"],
                        "a queued announcement for the superseded US recognizer never reaches speech state")
    }
}

@main
@MainActor
struct EnglishVoiceLocalesCheck {
    static func main() async throws {
        _ = await voiceLanguageTests()
        let fixtureURL = URL(fileURLWithPath: "native/macos/Robin/Tests/settings_state.json")
        let frame = try JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any] ?? [:]
        let home = URL(fileURLWithPath: try homePath(), isDirectory: true)
        let journey = SettingsJourney(root: home, fixture: frame)
        try await journey.run()
        await journey.legacyListener()
        print(LangTests.failed == 0 ? "ok" : "\(LangTests.failed) failed")
        exit(LangTests.failed == 0 ? 0 : 1)
    }

    private static func homePath() throws -> String {
        guard let home = ProcessInfo.processInfo.environment["ROBIN_ENGLISH_TEST_HOME"], !home.isEmpty else {
            throw CocoaError(.fileNoSuchFile)
        }
        return home
    }
}
