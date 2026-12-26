import Carbon.HIToolbox
import Foundation

// What the command bar decides, with no window in it: the words of each state, what Return, Esc and Up do, how typed and
// pasted text goes out, the clock and the shortcut keys (docs/ui.md 3.3 to 3.6). Foundation and Carbon constants only, so a
// test reads every row without a screen.

/// How the bar looks for one moment of a task.
struct BarFace: Equatable, Sendable {
    enum Dot: Equatable, Sendable { case idle, listening, working, paused, waiting, done, error }
    /// E7 to E10, left to right.
    enum Button: Equatable, Hashable, CaseIterable, Sendable {
        case stop, goOn, again, settings
        var title: String {
            switch self {
            case .stop: "Stop"
            case .goOn: "Go on"
            case .again: "Try again"
            case .settings: "Settings\u{2026}"
            }
        }
    }

    var dot: Dot
    /// The arc turns: a task is working.
    var spinning: Bool
    /// E3. Empty: the field takes the line.
    var status: String
    var placeholder: String
    var buttons: [Button]
    /// E6, and the microphone beside it.
    var model: Bool
    /// E5.
    var clock: Bool
    /// The bar is a second row taller: a task is on or has just ended.
    var twoRows: Bool { !status.isEmpty }
    /// The status is a failure: the text is red.
    var failed: Bool { dot == .error }

    struct Context: Equatable, Sendable {
        /// The task the bar shows. nil: none, or its end has gone from the bar.
        var task: TaskState?
        /// The bar has the keyboard and holds text.
        var typing = false
        /// Esc was pressed once in the last second of a running task.
        var escArmed = false
        /// robind has been away for over 3 s.
        var reconnecting = false
        /// The live words of what Robin hears, or nil.
        var heard: String?
    }

    /// The table of docs/ui.md 3.4. The words of the mark stay the source: `label` is what robind says.
    static func of(_ c: Context) -> BarFace {
        let idle = "What should I do?", next = "What next?"
        if c.reconnecting {
            return BarFace(dot: .paused, spinning: false, status: "Reconnecting\u{2026}", placeholder: c.task == nil ? idle : next, buttons: [], model: false, clock: false)
        }
        guard let t = c.task else {
            if let h = c.heard, !h.isEmpty { return BarFace(dot: .listening, spinning: false, status: h, placeholder: idle, buttons: [], model: true, clock: false) }
            return BarFace(dot: .idle, spinning: false, status: "", placeholder: idle, buttons: [], model: true, clock: false)
        }
        let say = t.label.isEmpty ? nil : t.label
        func face(_ dot: Dot, _ status: String, _ placeholder: String, _ buttons: [Button], spin: Bool = false, model: Bool = false, clock: Bool = true) -> BarFace {
            BarFace(dot: dot, spinning: spin, status: status, placeholder: placeholder, buttons: buttons, model: model, clock: clock)
        }
        let running: Bool = [.working, .pausedShort, .paused, .waiting, .asking, .limit].contains(t.phase)
        // Esc once, and the second one stops: said before anything else of a running task.
        if running && c.escArmed { return face(.paused, "Press Esc again to stop", "Add to this task\u{2026}", [.stop]) }
        switch t.phase {
        case .working:
            if c.typing { return face(.paused, "Paused while you type", "Add to this task\u{2026}", [.stop]) }
            return face(.working, say ?? "Working\u{2026}", "Add to this task\u{2026}", [.stop], spin: true)
        case .pausedShort:
            if c.typing { return face(.paused, "Paused while you type", "Add to this task\u{2026}", [.stop]) }
            return face(.paused, say ?? "Paused", "Add to this task\u{2026}", [.stop])
        case .paused:
            if c.typing { return face(.paused, "Paused while you type", "Add to this task\u{2026}", [.stop]) }
            return face(.paused, "Paused", "Add to this task\u{2026}", [.goOn, .stop])
        case .waiting: return face(.waiting, "Waiting for your OK", "Or type what to do instead\u{2026}", [.stop])
        case .asking: return face(.waiting, "Waiting for your answer", "Type your answer\u{2026}", [.stop])
        case .limit: return face(.paused, "I did \(max(t.step, 1)) steps. Go on?", next, [.goOn, .stop])
        case .done: return face(.done, "Done", next, [], model: true)
        case .stopped: return face(.idle, "Stopped.", next, [.again], model: true, clock: false)
        case .failed: return face(.error, "Couldn\u{2019}t finish", next, t.fix == nil ? [.again] : [.again, .settings], model: true, clock: false)
        }
    }
}

/// E5: "Step 3 · 0:12".
enum BarClock {
    /// Run time in seconds: what robind counted, and the time since it said so while the task works.
    static func seconds(ms: Double, since: Double, working: Bool) -> Int {
        Int(max(0, ms + (working ? max(0, since) * 1000 : 0)) / 1000)
    }

    static func text(step: Int, seconds s: Int) -> String {
        let t = s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
        return "Step \(max(step, 1)) \u{00B7} \(t)"
    }

    /// The tooltip after the task: "First action 1.4 s".
    static func first(ms: Double?) -> String? { ms.map { String(format: "First action %.1f s", max(0, $0) / 1000) } }

    /// How long the bar stays after "Done": at least 8 s, words at 3.5 a second, at most 30 s.
    static func stay(words: Int) -> Double { min(30, max(8, Double(words) / 3.5)) }
}

/// What the keys of the bar do.
enum BarKeys {
    enum Return: Equatable { case nothing, send, wait }
    /// Return in the field. An empty field sends nothing. While robind is away the words stay where they are.
    static func returnKey(text: String, reconnecting: Bool) -> Return {
        if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return .nothing }
        return reconnecting ? .wait : .send
    }

    enum Esc: Equatable {
        /// An approval card is up: it takes the key and refuses. The bar does nothing.
        case card
        /// The first press of a running task, which robind pauses on. The bar says "Press Esc again to stop".
        case arm
        /// The second press within a second: robind stops.
        case stop
        case clear, close
    }

    /// `armed`: the seconds since the first press, nil when none counts.
    static func esc(card: Bool, running: Bool, armedFor armed: Double?, textEmpty: Bool) -> Esc {
        if card { return .card }
        if running { return armed.map { $0 <= 1 } == true ? .stop : .arm }
        return textEmpty ? .close : .clear
    }

    /// Up in an empty field opens the history, once there is one.
    static func upOpensHistory(text: String, rows: Int) -> Bool { text.isEmpty && rows > 0 }
}

/// Typed words as `typed` takes them.
enum BarText {
    /// The most `typed` takes (docs/PROTOCOL.md).
    static let limit = 4000

    /// The words as sent: trimmed and at most 4000 characters, and `pasted` ranges, in Unicode scalars, moved to match and
    /// cut to what is left. A range that is empty after that goes.
    static func prepare(_ text: String, pasted: [Range<Int>]) -> (text: String, pasted: [Range<Int>]) {
        let scalars = Array(text.unicodeScalars)
        var lo = 0, hi = scalars.count
        while lo < hi, scalars[lo].properties.isWhitespace { lo += 1 }
        while hi > lo, scalars[hi - 1].properties.isWhitespace { hi -= 1 }
        hi = min(hi, lo + limit)
        var view = String.UnicodeScalarView()
        view.append(contentsOf: scalars[lo..<hi])
        let n = hi - lo
        let moved = pasted.compactMap { r -> Range<Int>? in
            let a = max(0, r.lowerBound - lo), b = min(n, r.upperBound - lo)
            return a < b ? a..<b : nil
        }
        return (String(view), moved)
    }
}

/// The rows of the history under the field (E12). In memory, one task.
struct BarHistory: Equatable, Sendable {
    enum Who: Equatable, Sendable { case you, youAdded, robin }
    struct Row: Equatable, Sendable, Identifiable {
        var id: Int
        var who: Who
        var text: String
        var who_: String { who == .you ? "You" : who == .youAdded ? "You added" : "Robin" }
    }
    static let cap = 200
    private(set) var rows: [Row] = []
    private var next = 0
    /// Typed words not yet taken for anything: `typed_ok` names them.
    private var open: [String: Int] = [:]

    var count: Int { rows.count }
    /// E13 needs two rows.
    var chevron: Bool { rows.count >= 2 }

    mutating func clear() { rows = []; open = [:] }

    private mutating func append(_ who: Who, _ text: String) -> Int {
        next += 1
        rows.append(Row(id: next, who: who, text: text))
        if rows.count > BarHistory.cap { rows.removeFirst(rows.count - BarHistory.cap) }
        return next
    }

    /// The words the user sent, under the id `typed` carried.
    mutating func typed(id: String, _ text: String) { open[id] = append(.you, text) }

    /// `typed_ok`: a steer is "You added". Words that began a task replace what the last task left.
    mutating func taken(id: String, as how: TypedAs) {
        guard let row = open.removeValue(forKey: id), let i = rows.firstIndex(where: { $0.id == row }) else { return }
        switch how {
        case .steer: rows[i].who = .youAdded
        case .task: rows = [rows[i]]
        default: break
        }
    }

    /// What Robin said: status lines and answers. The same line twice in a row is one row.
    mutating func robin(_ text: String) {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty, rows.last(where: { $0.who == .robin })?.text != t || rows.last?.who != .robin else { return }
        _ = append(.robin, t)
    }
}

/// A key that opens the bar from anywhere: `ctrl+alt+space` (docs/PROTOCOL.md `shortcut`).
struct Shortcut: Equatable, Sendable {
    struct Mods: OptionSet, Sendable { let rawValue: Int
        static let ctrl = Mods(rawValue: 1), alt = Mods(rawValue: 2), cmd = Mods(rawValue: 4), shift = Mods(rawValue: 8)
    }
    var mods: Mods
    /// Name and key code, as `names` has them.
    var key: String

    static let names: [String: Int] = {
        var m: [String: Int] = ["space": kVK_Space, "return": kVK_Return, "tab": kVK_Tab, "escape": kVK_Escape, "delete": kVK_Delete,
                                "left": kVK_LeftArrow, "right": kVK_RightArrow, "up": kVK_UpArrow, "down": kVK_DownArrow,
                                "-": kVK_ANSI_Minus, "=": kVK_ANSI_Equal, "[": kVK_ANSI_LeftBracket, "]": kVK_ANSI_RightBracket,
                                ";": kVK_ANSI_Semicolon, "'": kVK_ANSI_Quote, ",": kVK_ANSI_Comma, ".": kVK_ANSI_Period,
                                "/": kVK_ANSI_Slash, "\\": kVK_ANSI_Backslash, "`": kVK_ANSI_Grave]
        let letters: [(String, Int)] = [("a", kVK_ANSI_A), ("b", kVK_ANSI_B), ("c", kVK_ANSI_C), ("d", kVK_ANSI_D), ("e", kVK_ANSI_E),
            ("f", kVK_ANSI_F), ("g", kVK_ANSI_G), ("h", kVK_ANSI_H), ("i", kVK_ANSI_I), ("j", kVK_ANSI_J), ("k", kVK_ANSI_K),
            ("l", kVK_ANSI_L), ("m", kVK_ANSI_M), ("n", kVK_ANSI_N), ("o", kVK_ANSI_O), ("p", kVK_ANSI_P), ("q", kVK_ANSI_Q),
            ("r", kVK_ANSI_R), ("s", kVK_ANSI_S), ("t", kVK_ANSI_T), ("u", kVK_ANSI_U), ("v", kVK_ANSI_V), ("w", kVK_ANSI_W),
            ("x", kVK_ANSI_X), ("y", kVK_ANSI_Y), ("z", kVK_ANSI_Z), ("0", kVK_ANSI_0), ("1", kVK_ANSI_1), ("2", kVK_ANSI_2),
            ("3", kVK_ANSI_3), ("4", kVK_ANSI_4), ("5", kVK_ANSI_5), ("6", kVK_ANSI_6), ("7", kVK_ANSI_7), ("8", kVK_ANSI_8),
            ("9", kVK_ANSI_9)]
        for (k, v) in letters { m[k] = v }
        let f = [kVK_F1, kVK_F2, kVK_F3, kVK_F4, kVK_F5, kVK_F6, kVK_F7, kVK_F8, kVK_F9, kVK_F10, kVK_F11, kVK_F12]
        for (i, v) in f.enumerated() { m["f\(i + 1)"] = v }
        return m
    }()

    var keyCode: Int { Shortcut.names[key] ?? -1 }
    /// Control, Option or Command is needed: Shift and a key alone is a letter somebody types.
    var valid: Bool { keyCode >= 0 && !mods.intersection([.ctrl, .alt, .cmd]).isEmpty }

    /// `ctrl+alt+space`. nil: the text is none or is not a shortcut.
    init?(_ text: String) {
        var mods: Mods = [], key: String?
        for part in text.lowercased().split(separator: "+", omittingEmptySubsequences: false).map(String.init) {
            switch part {
            case "ctrl": mods.insert(.ctrl)
            case "alt": mods.insert(.alt)
            case "cmd": mods.insert(.cmd)
            case "shift": mods.insert(.shift)
            default:
                guard key == nil, Shortcut.names[part] != nil else { return nil }
                key = part
            }
        }
        guard let key else { return nil }
        self.mods = mods
        self.key = key
        guard valid else { return nil }
    }

    init(mods: Mods, key: String) { self.mods = mods; self.key = key }

    /// From a key press in the recorder. nil: a key this does not know, or none of Control, Option and Command.
    init?(keyCode: Int, mods: Mods) {
        guard let name = Shortcut.names.first(where: { $0.value == keyCode })?.key else { return nil }
        let s = Shortcut(mods: mods, key: name)
        guard s.valid else { return nil }
        self = s
    }

    /// The text of settings.json.
    var text: String {
        var parts: [String] = []
        if mods.contains(.ctrl) { parts.append("ctrl") }
        if mods.contains(.alt) { parts.append("alt") }
        if mods.contains(.cmd) { parts.append("cmd") }
        if mods.contains(.shift) { parts.append("shift") }
        return (parts + [key]).joined(separator: "+")
    }

    /// For a person: ⌃⌥Space.
    var symbols: String {
        var s = ""
        if mods.contains(.ctrl) { s += "\u{2303}" }
        if mods.contains(.alt) { s += "\u{2325}" }
        if mods.contains(.shift) { s += "\u{21E7}" }
        if mods.contains(.cmd) { s += "\u{2318}" }
        let shown: [String: String] = ["left": "\u{2190}", "right": "\u{2192}", "up": "\u{2191}", "down": "\u{2193}", "return": "Return", "tab": "Tab",
                                       "escape": "Esc", "delete": "Delete", "space": "Space"]
        return s + (shown[key] ?? key.uppercased())
    }

    /// The key a menu item shows beside its title (NSMenuItem.keyEquivalent), and its modifiers as NSEvent.ModifierFlags bits.
    var menuKey: String {
        let special: [String: UInt32] = ["space": 0x20, "return": 0x0D, "tab": 0x09, "escape": 0x1B, "delete": 0x7F,
                                         "up": 0xF700, "down": 0xF701, "left": 0xF702, "right": 0xF703]
        if let u = special[key], let c = Unicode.Scalar(u) { return String(Character(c)) }
        if key.count > 1, key.hasPrefix("f"), let n = Int(key.dropFirst()), let c = Unicode.Scalar(UInt32(0xF703 + n)) { return String(Character(c)) }
        return key
    }

    var menuMask: UInt {
        (mods.contains(.shift) ? 1 << 17 : 0) | (mods.contains(.ctrl) ? 1 << 18 : 0) | (mods.contains(.alt) ? 1 << 19 : 0) | (mods.contains(.cmd) ? 1 << 20 : 0)
    }

    var carbonModifiers: UInt32 {
        (mods.contains(.ctrl) ? UInt32(controlKey) : 0) | (mods.contains(.alt) ? UInt32(optionKey) : 0)
            | (mods.contains(.cmd) ? UInt32(cmdKey) : 0) | (mods.contains(.shift) ? UInt32(shiftKey) : 0)
    }
}

// MARK: place of the bar and the mark

/// The three places along the top of a display where the bar and the mark sit (docs/ui.md U15, S19).
enum BarAnchor: String, CaseIterable, Sendable {
    case left, center, right

    /// What VoiceOver offers to move the bar there.
    var action: String {
        switch self {
        case .left: "Move bar left"
        case .center: "Move bar to center"
        case .right: "Move bar right"
        }
    }
}

/// One display, as far as the place of the bar depends on it.
struct BarScreen: Equatable, Sendable {
    var frame: CGRect
    /// Without the menu bar and the Dock.
    var visible: CGRect
    /// The notch's height, 0 without one.
    var topInset: CGFloat

    /// The top edge of the mark and the bar: under the notch or the menu bar.
    var top: CGFloat { topInset > 0 ? frame.maxY - topInset - 6 : visible.maxY - 6 }
}

enum BarPlace {
    /// The UserDefaults key of the anchor.
    static let key = "barAnchor"
    /// The least between the bar and the edge of what is visible.
    static let margin: CGFloat = 12

    /// What was chosen, centre when nothing or something unknown is kept.
    static func stored(_ d: UserDefaults) -> BarAnchor { d.string(forKey: key).flatMap(BarAnchor.init(rawValue:)) ?? .center }
    static func store(_ a: BarAnchor, in d: UserDefaults) { d.set(a.rawValue, forKey: key) }

    /// The left edge of something `width` wide, kept inside what is visible.
    static func clamp(x: CGFloat, width: CGFloat, on s: BarScreen) -> CGFloat {
        min(max(x, s.visible.minX), max(s.visible.minX, s.visible.maxX - width))
    }

    /// The left edge at an anchor. The middle is the display's, which is where the notch is.
    static func x(_ a: BarAnchor, width: CGFloat, on s: BarScreen) -> CGFloat {
        switch a {
        case .left: clamp(x: s.visible.minX + margin, width: width, on: s)
        case .center: clamp(x: (s.frame.midX - width / 2).rounded(), width: width, on: s)
        case .right: clamp(x: (s.visible.maxX - margin - width).rounded(), width: width, on: s)
        }
    }

    /// The anchor nearest to where the middle of the bar was let go. A tie is the centre.
    static func nearest(midX: CGFloat, width: CGFloat, on s: BarScreen) -> BarAnchor {
        var best = BarAnchor.center
        var gap = abs(midX - (x(.center, width: width, on: s) + width / 2))
        for a in [BarAnchor.left, .right] {
            let g = abs(midX - (x(a, width: width, on: s) + width / 2))
            if g < gap { best = a; gap = g }
        }
        return best
    }

    /// The display a point is on, as NSMouseInRect decides it (not flipped: the top edge belongs to the display, the bottom
    /// one does not). nil: in no display.
    static func screen(at p: CGPoint, in frames: [CGRect]) -> Int? {
        frames.firstIndex { p.x >= $0.minX && p.x < $0.maxX && p.y > $0.minY && p.y <= $0.maxY }
    }
}

/// A pull on the glass of the bar: along the top of the display, and only once it has gone a few points, so that a click on
/// the glass stays a click.
struct BarDrag: Equatable, Sendable {
    static let slop: CGFloat = 4
    private let mouse: CGFloat, left: CGFloat
    private(set) var moved = false

    init(mouseX: CGFloat, left: CGFloat) { mouse = mouseX; self.left = left }

    /// The left edge of the bar while the pointer is at `x`. nil while it is still a click.
    mutating func move(to x: CGFloat, width: CGFloat, on s: BarScreen) -> CGFloat? {
        if !moved {
            guard abs(x - mouse) >= BarDrag.slop else { return nil }
            moved = true
        }
        return BarPlace.clamp(x: left + x - mouse, width: width, on: s)
    }
}

// MARK: sound level

/// How the dot of a listening mark or bar shows the microphone (docs/ui.md UI24).
enum MicDot {
    /// The dot grows by this much at the loudest.
    static let grow: CGFloat = 0.75

    /// The size of the dot, 1 for its own, at a level from 0 (a quiet room) to 1. With Reduce Motion it never changes.
    static func scale(level: Float, reduceMotion: Bool) -> CGFloat {
        guard !reduceMotion, level.isFinite else { return 1 }
        return 1 + grow * CGFloat(min(1, max(0, level)))
    }
}

/// Who looks at the microphone's level. Ears measures only while somebody does: the first to ask starts it, the last to leave
/// stops it. The level comes from the audio Robin listens to anyway: nothing here opens the microphone.
@MainActor
final class LevelFeed {
    private var users: [String: @MainActor (Float) -> Void] = [:]
    /// Told when the first user came (true) and when the last one went (false).
    var measuring: (Bool) -> Void = { _ in }

    var isMeasuring: Bool { !users.isEmpty }

    /// `f` nil: `who` no longer looks.
    func use(_ who: String, _ f: (@MainActor (Float) -> Void)?) {
        let was = isMeasuring
        if let f { users[who] = f } else { users.removeValue(forKey: who) }
        if isMeasuring != was { measuring(isMeasuring) }
    }

    func send(_ level: Float) { for f in users.values { f(level) } }
}
