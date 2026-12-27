import AppKit

@MainActor
final class ReviewDictationPanel: NSObject, NSWindowDelegate {
    private let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 500, height: 340),
                                styleMask: [.titled, .closable], backing: .buffered, defer: true)
    private let language = NSPopUpButton()
    private let status = NSTextField(wrappingLabelWithString: "")
    private let transcript = ReviewTranscriptView()
    private lazy var startButton = NSButton(title: "Start Recording", target: self, action: #selector(start))
    private lazy var stopButton = NSButton(title: "Stop Recording", target: self, action: #selector(stop))
    private lazy var copyButton = NSButton(title: "Copy", target: self, action: #selector(copyText))
    private lazy var useButton = NSButton(title: "Use in Robin", target: self, action: #selector(useText))

    let session: ReviewDictation
    private let choices: [ReviewDictation.Language]
    var paused: () -> Bool = { true }
    var use: (ReviewDictationDraft) -> Bool = { _ in false }

    init(tongues: Tongues, testMode: Bool, listening: any ReviewDictationListening) {
        choices = ReviewDictation.choices(tongues)
        session = ReviewDictation(testMode: testMode, listening: listening) {
            if #available(macOS 26.0, *), SpeechBackend.usesAnalyzer { return ReviewDictationRecorder() }
            return ReviewDictationLegacyRecorder()
        }
        super.init()

        panel.title = "Dictate for Review"
        panel.delegate = self
        panel.isReleasedWhenClosed = false
        language.addItems(withTitles: ["Choose a language"] + choices.map(\.name))
        language.setAccessibilityLabel("Dictation language")
        language.target = self
        language.action = #selector(languageChanged)
        transcript.isRichText = false
        transcript.isAutomaticQuoteSubstitutionEnabled = false
        transcript.isAutomaticTextCompletionEnabled = false
        transcript.isAutomaticSpellingCorrectionEnabled = false
        if #available(macOS 15.0, *) { transcript.writingToolsBehavior = .none }
        transcript.setAccessibilityLabel("Transcript")
        transcript.font = .systemFont(ofSize: NSFont.systemFontSize)
        transcript.textContainerInset = NSSize(width: 6, height: 6)
        transcript.isVerticallyResizable = true
        transcript.autoresizingMask = .width
        transcript.textContainer?.widthTracksTextView = true
        let scroll = NSScrollView()
        scroll.borderType = .bezelBorder
        scroll.hasVerticalScroller = true
        scroll.documentView = transcript

        let cancel = NSButton(title: "Cancel", target: self, action: #selector(close))
        let actions = NSStackView(views: [startButton, stopButton, copyButton, useButton, cancel])
        let content = NSStackView(views: [language, status, scroll, actions])
        content.orientation = .vertical
        content.alignment = .leading
        content.spacing = 12
        content.translatesAutoresizingMaskIntoConstraints = false
        let base = NSView()
        base.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: base.leadingAnchor, constant: 20),
            content.trailingAnchor.constraint(equalTo: base.trailingAnchor, constant: -20),
            content.topAnchor.constraint(equalTo: base.topAnchor, constant: 18),
            content.bottomAnchor.constraint(equalTo: base.bottomAnchor, constant: -18),
            scroll.widthAnchor.constraint(equalTo: content.widthAnchor),
            status.widthAnchor.constraint(equalTo: content.widthAnchor)
        ])
        panel.contentView = base
        panel.initialFirstResponder = language
        panel.center()
        session.changed = { [weak self] state in
            guard let self else { return }
            self.render(state)
            if state == .recording { self.panel.makeFirstResponder(self.stopButton) }
            if case .review = state { self.panel.makeFirstResponder(self.transcript) }
        }
        render(.ready)
    }

    func open() {
        NSApp.activate()
        panel.makeKeyAndOrderFront(nil)
    }

    @objc func close() { panel.close() }
    func windowWillClose(_ notification: Notification) { session.cancel() }
    func windowDidResignKey(_ notification: Notification) { session.focusLost() }

    @objc private func languageChanged() { render(session.state) }

    @objc private func start() {
        let index = language.indexOfSelectedItem - 1
        guard choices.indices.contains(index) else { return }
        session.start(choices[index], foreground: panel.isKeyWindow && NSApp.isActive, paused: paused())
    }

    @objc private func stop() { session.stop() }

    @objc private func copyText() {
        guard case .review = session.state, !transcript.string.isEmpty else { return }
        NSPasteboard.general.clearContents()
        if NSPasteboard.general.setString(transcript.string, forType: .string) {
            status.stringValue = "Copied as plain text."
        }
    }

    @objc private func useText() {
        guard case .review = session.state else { return }
        if let message = Self.useText(transcript.string, transfer: use) {
            status.stringValue = message
            return
        }
        close()
    }

    static func useText(_ text: String, transfer: (ReviewDictationDraft) -> Bool) -> String? {
        let draft: ReviewDictationDraft
        do {
            draft = try ReviewDictationDraft(validating: text)
        } catch {
            switch error {
            case .empty: return "Enter text to use in Robin."
            case .tooLong: return "Enter a shorter transcript to use it in Robin, or choose Copy."
            }
        }
        guard transfer(draft) else {
            return "Check that Robin is connected and the command bar is clear, then try again. You can also copy the transcript."
        }
        return nil
    }

    private func render(_ state: ReviewDictation.State) {
        let review: Bool
        if case .review(let text) = state {
            review = true
            if !transcript.isEditable { transcript.string = text }
        } else {
            review = false
            transcript.string = ""
        }
        let canStart = !state.capturing && state != .finishing && !review
        language.isEnabled = canStart
        startButton.isEnabled = canStart && language.indexOfSelectedItem > 0
        stopButton.isEnabled = state.capturing
        transcript.isEditable = review
        copyButton.isEnabled = review
        useButton.isEnabled = review
        status.stringValue = switch state {
        case .ready: "Choose an installed language, then start recording."
        case .starting: "Checking local dictation…"
        case .recording: "Recording. Choose Stop Recording when you finish."
        case .finishing: "Preparing the transcript…"
        case .review: "Edit the transcript here. In Robin, type your own instruction before the pasted text, then press Return."
        case .unavailable(let issue):
            switch issue {
            case .testMode: "Recording is unavailable in test mode."
            case .systemVersion: "Dictation for Review is unavailable on this Mac."
            case .microphone: "Allow Robin to use the microphone in System Settings, then try again."
            case .speechPermission: "Allow Speech Recognition in Robin’s Settings, then try again."
            case .languageMissing: "On-device dictation for this language is unavailable. Choose an installed language."
            case .paused: "Listening is paused. Resume listening from Robin’s menu to start dictation."
            case .listeningBusy: "Robin couldn’t start recording. Clear any pending approval, check the connection, then try again."
            case .incomplete: "Dictation did not finish. Try a shorter recording and choose Stop Recording when you finish speaking."
            case .failed: "Dictation stopped. Check your microphone and try again."
            }
        }
    }
}

@MainActor
private final class ReviewTranscriptView: NSTextView {
    override func insertTab(_ sender: Any?) { window?.selectNextKeyView(sender) }
    override func insertBacktab(_ sender: Any?) { window?.selectPreviousKeyView(sender) }
}
