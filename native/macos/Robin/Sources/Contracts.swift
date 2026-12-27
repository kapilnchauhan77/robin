import Foundation

// The messages between Robin and robind that carry a task, typed words, providers and the dot (docs/PROTOCOL.md).
// robind's side is crates/robind/src/ipc.rs, and both sides are tested with crates/robind/tests/fixtures/contracts.json.

/// Any JSON value: a setting as settings.json has it.
enum SettingValue: Equatable, Sendable, Decodable {
    case bool(Bool), number(Double), text(String), null
    case list([SettingValue]), object([String: SettingValue])

    /// `v`: from JSONSerialization, where true and 1 are the same class and only the type behind them differs.
    init?(json v: Any) {
        switch v {
        case is NSNull: self = .null
        case let n as NSNumber: self = CFGetTypeID(n) == CFBooleanGetTypeID() ? .bool(n.boolValue) : .number(n.doubleValue)
        case let s as String: self = .text(s)
        case let a as [Any]: self = .list(a.compactMap(SettingValue.init(json:)))
        case let o as [String: Any]: self = .object(o.compactMapValues(SettingValue.init(json:)))
        default: return nil
        }
    }

    init(from d: Decoder) throws {
        let c = try d.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let b = try? c.decode(Bool.self) { self = .bool(b) }
        else if let n = try? c.decode(Double.self) { self = .number(n) }
        else if let s = try? c.decode(String.self) { self = .text(s) }
        else if let a = try? c.decode([SettingValue].self) { self = .list(a) }
        else { self = .object(try c.decode([String: SettingValue].self)) }
    }

    var json: Any {
        switch self {
        case .bool(let b): b
        case .number(let n): n
        case .text(let t): t
        case .null: NSNull()
        case .list(let a): a.map(\.json)
        case .object(let o): o.mapValues(\.json)
        }
    }
}

// MARK: robind to the app

/// The fields a task adds to `capture_screen`. Without them a look is answered at once and with a picture.
struct TaskLook: Equatable, Sendable {
    enum Picture: String, Sendable { case no, yes, auto }
    struct Settle: Equatable, Sendable {
        /// The `hash` of the look before the action. nil: any change counts.
        var base: String?
        /// Also wait until two looks in a row are the same.
        var stable = false
        /// The element Robin just typed into: its text alone is no change.
        var own: String?
        var maxMs = 0.0
    }
    var task: String?
    var picture = Picture.yes
    var width: Int?
    var settle: Settle?
    private let frontWindow: Bool

    init(_ m: [String: Any] = [:]) {
        task = m["task"] as? String
        picture = (m["picture"] as? String).flatMap(Picture.init) ?? .yes
        width = m["width"] as? Int
        settle = (m["settle"] as? [String: Any]).map {
            Settle(base: $0["base"] as? String, stable: $0["stable"] as? Bool ?? false, own: $0["own"] as? String, maxMs: $0["max_ms"] as? Double ?? 0)
        }
        if let flag = m["front_window"] as? NSNumber, CFGetTypeID(flag) == CFBooleanGetTypeID(), flag.boolValue {
            frontWindow = picture == .no && m["width"] == nil && m["settle"] == nil
        } else {
            frontWindow = false
        }
    }

    /// Private to Hands captures: both ids must name this specific task and look.
    func allowsFrontWindow(id: String) -> Bool {
        guard frontWindow, let task, task.hasPrefix("h"), id.hasPrefix(task + ".c") else { return false }
        func positiveDecimal(_ digits: Substring) -> Bool {
            guard let first = digits.utf8.first, (49...57).contains(first) else { return false }
            return digits.utf8.allSatisfy { (48...57).contains($0) }
        }
        return positiveDecimal(task.dropFirst()) && positiveDecimal(id.dropFirst(task.count + 2))
    }
}

/// `act.expect`: what robind judged, to compare with the live screen just before the first event of the action.
struct Expect: Equatable, Sendable {
    struct Focus: Equatable, Sendable { var role: String, label: String }
    var pid: Int?
    var window: Int?
    var role: String?
    var label: String?
    /// For `key` and `type`: what has the keyboard.
    var focus: Focus?
    /// For `key` and `type`: the label of the default button.
    var defaultButton: String?

    init(_ m: [String: Any]) {
        pid = m["pid"] as? Int
        window = m["window"] as? Int
        role = m["role"] as? String
        label = m["label"] as? String
        focus = (m["focus"] as? [String: Any]).map { Focus(role: $0["role"] as? String ?? "", label: $0["label"] as? String ?? "") }
        defaultButton = m["default"] as? String
    }
}

/// `task_state`. `label` and `say` can hold screen text: never logged.
struct TaskState: Equatable, Sendable {
    enum Phase: String, Sendable {
        case working, pausedShort = "paused_short", paused, waiting, asking, limit, done, stopped, failed
    }
    enum Fix: String, Sendable { case signIn = "sign_in", permission, provider, screenshots }
    var id: String
    var phase: Phase
    var label: String
    /// Model turns, of at most `max`.
    var step: Int
    var max: Int
    var actions: Int
    /// Run time without pauses. The app counts on from here while `phase` is `working`.
    var ms: Double
    /// From the request to the first action.
    var firstMs: Double?
    var model: String?
    var say: String?
    /// Why it ended, as a code.
    var end: String?
    var fix: Fix?

    /// nil: no id, or a phase this app does not know.
    init?(_ m: [String: Any]) {
        guard let id = m["id"] as? String, let phase = (m["phase"] as? String).flatMap(Phase.init) else { return nil }
        self.id = id
        self.phase = phase
        label = m["label"] as? String ?? ""
        step = m["step"] as? Int ?? 0
        max = m["max"] as? Int ?? 0
        actions = m["actions"] as? Int ?? 0
        ms = m["ms"] as? Double ?? 0
        firstMs = m["first_ms"] as? Double
        model = m["model"] as? String
        say = m["say"] as? String
        end = m["end"] as? String
        fix = (m["fix"] as? String).flatMap(Fix.init)
    }
}

/// `heard`: the words of one sentence to Robin. Never logged.
struct HeardWords: Equatable, Sendable {
    enum Stage: String, Sendable { case live, sent, joined }
    var utterance: Int
    var text: String
    var stage: Stage

    init?(_ m: [String: Any]) {
        guard let u = m["utt"] as? Int, let t = m["text"] as? String, let s = (m["stage"] as? String).flatMap(Stage.init) else { return nil }
        (utterance, text, stage) = (u, t, s)
    }
}

/// `typed_ok.as`: what typed words were taken for.
enum TypedAs: String, Sendable { case command, task, steer, question, answer, handoff, setting, refused }

/// `provider_done`.
struct ProviderDone: Equatable, Sendable {
    var ok: Bool
    /// `no_key`, `bad_key` and so on.
    var code: String?
    var firstMs: Double?
    var models: [String]

    init(_ m: [String: Any]) {
        ok = m["ok"] as? Bool ?? false
        code = m["code"] as? String
        firstMs = m["first_ms"] as? Double
        models = m["models"] as? [String] ?? []
    }
}

/// `dot_draft`: text for the message box of the user's dot. Never logged.
struct DotDraft: Equatable, Sendable {
    var ref: String
    var text: String

    init?(_ m: [String: Any]) {
        guard let r = m["ref"] as? String, let t = m["text"] as? String else { return nil }
        (ref, text) = (r, t)
    }
}

// MARK: the app to robind

/// What an element, or what is on top after an action, belongs to.
enum Layer: String, Sendable { case window, menu, sheet, dialog, popover, menubar }

/// `act_result.after`: a few accessibility calls made right after the action.
struct After: Equatable, Sendable {
    struct Focus: Equatable, Sendable {
        /// nil when the task's last look did not list this element.
        var id: String?
        var role: String
        var label: String?
        var secure = false
        /// Text can be typed into it.
        var text = false
    }
    var pid: Int?
    var app: String?
    var window: Int?
    var title: String?
    var layer = Layer.window
    /// The text of the dialog or sheet on top.
    var dialog: String?
    var focus: Focus?
    /// The label of the default button.
    var defaultButton: String?

    var json: [String: Any] {
        ["pid": orNull(pid), "app": orNull(app), "window": orNull(window), "title": orNull(title), "layer": layer.rawValue, "dialog": orNull(dialog),
         "focus": orNull(focus.map { ["id": orNull($0.id), "role": $0.role, "label": orNull($0.label), "secure": $0.secure, "text": $0.text] as [String: Any] }),
         "default": orNull(defaultButton)]
    }
}

/// The fields of `screen` that answer a look of a task. They go beside `elements`, `snapshot` and the picture. An
/// element of such a look also has `state`, `layer` (a `Layer`) and `dialog`.
struct TaskScreen: Equatable, Sendable {
    enum Settled: String, Sendable { case changed, unchanged, cap }
    var task: String
    var pid: Int?
    var bundleID: String?
    var window: Int?
    /// Of role, label, value and state of all listed elements. Never logged.
    var hash: String
    /// More elements were there than the list holds.
    var cut = false
    /// nil without `settle`.
    var settled: Settled?
    var waitedMs = 0.0
    var walkMs = 0.0
    /// A macOS alert is on top.
    var alert = false
    var menus: [String] = []
    var running: [String] = []
    /// What the picture shows, in Quartz points. nil: the whole display.
    var crop: CGRect?

    var fields: [String: Any] {
        ["task": task, "pid": orNull(pid), "bundle_id": orNull(bundleID), "window": orNull(window), "hash": hash, "cut": cut,
         "settled": orNull(settled?.rawValue), "waited_ms": waitedMs, "walk_ms": walkMs, "alert": alert, "menus": menus, "running": running,
         "crop": orNull(crop.map { ["x": $0.minX, "y": $0.minY, "w": $0.width, "h": $0.height] })]
    }
}

private func orNull(_ v: Any?) -> Any { v ?? NSNull() }

enum TalkKeyEvent {
    case press(Double)
    case release(Double)
    case cancel
}

/// What robind and the bar say to each other. The bar sets the closures and calls the methods.
@MainActor
final class BarLink {
    enum TaskButton: String { case stop, goOn = "go_on", again }
    private let send: ([String: Any]) -> Void
    private var typedCount = 0
    /// The running task, or the last one. nil: none since robind started.
    private(set) var task: TaskState?
    var onTask: (TaskState?) -> Void = { _ in }
    var onHeard: (HeardWords) -> Void = { _ in }
    /// The id that `type` returned, and what the words were taken for.
    var onTyped: (String, TypedAs) -> Void = { _, _ in }
    var onTalkKey: (TalkKeyEvent) -> Void = { _ in }

    init(send: @escaping ([String: Any]) -> Void) { self.send = send }

    /// False: not a message for the bar.
    func receive(_ m: [String: Any]) -> Bool {
        switch m["type"] as? String {
        case "task_state": if let t = TaskState(m) { task = t; onTask(t) }
        case "heard": if let h = HeardWords(m) { onHeard(h) }
        case "typed_ok":
            // A word this app does not know: taken all the same.
            if let id = m["id"] as? String { onTyped(id, (m["as"] as? String).flatMap(TypedAs.init) ?? .command) }
        default: return false
        }
        return true
    }

    /// A new robind knows no task.
    func newDaemon() {
        guard task != nil else { return }
        task = nil
        onTask(nil)
    }

    /// `pasted`: `[start, end)` ranges of `text`, in Unicode scalars, that came from the clipboard or a drop.
    func type(_ text: String, pasted: [Range<Int>] = []) -> String {
        typedCount += 1
        let id = "t\(typedCount)"
        send(["type": "typed", "id": id, "text": text, "pasted": pasted.map { [$0.lowerBound, $0.upperBound] }, "t": nowMs()])
        return id
    }
    /// The microphone button: after `true` the next sentence needs no "Robin".
    func listen(_ on: Bool) { send(["type": "listen", "on": on]) }
    func press(_ b: TaskButton) { send(["type": "task", "do": b.rawValue]) }
    /// The bar got or lost the keyboard.
    func focus(_ on: Bool) { send(["type": "bar", "focus": on]) }
    /// The user stopped typing for a moment.
    func prepare() { send(["type": "prepare"]) }
}
