import AppKit
import SwiftUI

/// The colours of the window. The system's secondary text is under 4.5 to 1 on the grey groups, so the window has its own.
/// With Increase Contrast the faint ones become stronger.
enum Look {
    static let back = tone(0xFFFFFF, 0x1E1F21)
    static let group = tone(0xF4F4F5, 0x2A2B2E)
    static let text = tone(.black.withAlphaComponent(0.87), .white.withAlphaComponent(0.91), strong: 1)
    static let quiet = tone(.black.withAlphaComponent(0.62), .white.withAlphaComponent(0.66), strong: 0.85)
    static let line = tone(.black.withAlphaComponent(0.1), .white.withAlphaComponent(0.1), strong: 0.5)
    static let button = tone(0xFFFFFF, 0x47494D)
    static let buttonEdge = tone(.black.withAlphaComponent(0.2), .white.withAlphaComponent(0.14), strong: 0.7)
    static let field = tone(0xFFFFFF, 0x17181A)
    static let fieldEdge = tone(.black.withAlphaComponent(0.46), .white.withAlphaComponent(0.4), strong: 0.7)
    static let track = tone(0x85878C, 0x7D8086)
    static let ok = tone(0x1B7F36, 0x4CC668)
    static let warn = tone(0x9A5B00, 0xF0AE4B)
    static let bad = tone(0xC4271B, 0xFF8178)
    static let meterOff = tone(0xC5C7CB, 0x4B4D52)

    /// The user's accent colour, dark enough for white text.
    static let accent = Color(nsColor: NSColor(name: nil) { a in
        var c = NSColor.controlAccentColor
        a.performAsCurrentDrawingAppearance { c = NSColor.controlAccentColor.usingColorSpace(.sRGB) ?? c }
        while contrastToWhite(c) < 4.5 {
            c = NSColor(srgbRed: c.redComponent * 0.96, green: c.greenComponent * 0.96, blue: c.blueComponent * 0.96, alpha: 1)
        }
        return c
    })

    private static func contrastToWhite(_ c: NSColor) -> CGFloat {
        let l = [(c.redComponent, 0.2126), (c.greenComponent, 0.7152), (c.blueComponent, 0.0722)].reduce(0.0) { sum, p in
            sum + p.1 * (p.0 <= 0.04045 ? p.0 / 12.92 : pow((p.0 + 0.055) / 1.055, 2.4))
        }
        return 1.05 / (l + 0.05)
    }

    private static func tone(_ light: Int, _ dark: Int) -> Color {
        func rgb(_ v: Int) -> NSColor {
            NSColor(srgbRed: CGFloat(v >> 16 & 255) / 255, green: CGFloat(v >> 8 & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
        }
        return tone(rgb(light), rgb(dark), strong: nil)
    }

    private static func tone(_ light: NSColor, _ dark: NSColor, strong: CGFloat?) -> Color {
        Color(nsColor: NSColor(name: nil) { a in
            let name = a.bestMatch(from: [.aqua, .darkAqua, .accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua])
            let c = name == .darkAqua || name == .accessibilityHighContrastDarkAqua ? dark : light
            guard let strong, name == .accessibilityHighContrastAqua || name == .accessibilityHighContrastDarkAqua else { return c }
            return c.withAlphaComponent(strong)
        })
    }
}

// MARK: groups and rows

/// A heading, rows on one grey plate with lines between them, and a footnote.
struct SettingsGroup<Rows: View>: View {
    var title = ""
    var foot = ""
    @ViewBuilder var rows: Rows
    @Environment(\.displayScale) private var scale

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !title.isEmpty {
                Text(title).font(.body.weight(.semibold)).foregroundStyle(Look.text).padding(.leading, 12).accessibilityAddTraits(.isHeader)
            }
            groupRows
                .background(Look.group, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
            if !foot.isEmpty { SmallText(foot, widest: .infinity).padding(.horizontal, 12) }
        }
    }

    @ViewBuilder private var groupRows: some View {
        if #available(macOS 15, *) {
            Group(subviews: rows) { list in
                VStack(spacing: 0) {
                    ForEach(list) { row in
                        // One pixel of the display: half a point would be rounded to nothing on some rows without Retina.
                        if row.id != list.first?.id { Rectangle().fill(Look.line).frame(height: 1 / scale).padding(.horizontal, 12) }
                        row
                    }
                }
            }
        } else {
            // SwiftUI lays out the builder’s children in order. Only the gaps show the line color.
            VStack(spacing: 1 / scale) {
                Group { rows }.frame(maxWidth: .infinity).background(Look.group)
            }
            .background {
                Rectangle().fill(Look.line).padding(.horizontal, 12)
            }
        }
    }
}

/// The small grey text below a title or a group.
struct SmallText: View {
    private let text: String
    private let widest: CGFloat
    init(_ text: String, widest: CGFloat = 420) { self.text = text; self.widest = widest }
    var body: some View {
        Text(text).font(.subheadline).foregroundStyle(Look.quiet).fixedSize(horizontal: false, vertical: true).frame(maxWidth: widest, alignment: .leading)
    }
}

/// Text on the left, controls on the right. In a narrow window the controls go below the text when both don't fit.
struct RowLayout: Layout {
    private let gap: CGFloat = 10
    /// The text keeps at least this width beside the controls, or its own when that is less.
    private let least: CGFloat = 140

    private struct Plan { var text: CGRect, controls: CGRect, height: CGFloat }

    private func plan(_ width: CGFloat, _ v: Subviews) -> Plan {
        let title = v[0], controls = v[1]
        let want = controls.sizeThatFits(.unspecified)
        guard want.width > 0 else {
            let t = title.sizeThatFits(ProposedViewSize(width: width, height: nil))
            return Plan(text: CGRect(x: 0, y: 0, width: width, height: t.height), controls: .zero, height: t.height)
        }
        let keep = min(least, title.sizeThatFits(.unspecified).width)
        if want.width + gap + keep <= width {
            let room = width - want.width - gap
            let t = title.sizeThatFits(ProposedViewSize(width: room, height: nil)), h = max(t.height, want.height)
            return Plan(text: CGRect(x: 0, y: (h - t.height) / 2, width: room, height: t.height),
                        controls: CGRect(x: width - want.width, y: (h - want.height) / 2, width: want.width, height: want.height), height: h)
        }
        let t = title.sizeThatFits(ProposedViewSize(width: width, height: nil))
        let c = controls.sizeThatFits(ProposedViewSize(width: min(width, want.width), height: nil)), top = t.height > 0 ? t.height + 6 : 0
        return Plan(text: CGRect(x: 0, y: 0, width: width, height: t.height),
                    controls: CGRect(x: width - c.width, y: top, width: c.width, height: c.height), height: top + c.height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let w = proposal.width ?? 400
        return CGSize(width: w, height: plan(w, subviews).height)
    }

    func placeSubviews(in b: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let p = plan(b.width, subviews)
        subviews[0].place(at: CGPoint(x: b.minX + p.text.minX, y: b.minY + p.text.minY), proposal: ProposedViewSize(p.text.size))
        subviews[1].place(at: CGPoint(x: b.minX + p.controls.minX, y: b.minY + p.controls.minY), proposal: ProposedViewSize(p.controls.size))
    }
}

struct SettingsRow<Controls: View>: View {
    var title: String
    var sub = ""
    /// Takes the place of `sub`, in red.
    var error: String?
    var dim = false
    var low = false
    /// What VoiceOver calls the row, when the title is not enough.
    var spoken: String?
    @ViewBuilder var controls: Controls

    var body: some View {
        RowLayout {
            VStack(alignment: .leading, spacing: 1) {
                if !title.isEmpty {
                    Text(title).font(.body).foregroundStyle(dim ? Look.quiet : Look.text).fixedSize(horizontal: false, vertical: true)
                }
                if let error { ErrorText(error).padding(.top, 2) } else if !sub.isEmpty { SmallText(sub) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 8) { controls }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, low ? 6 : 7)
        .frame(minHeight: low ? 30 : 38)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(spoken ?? title)
    }
}

extension SettingsRow where Controls == EmptyView {
    init(title: String, sub: String = "", dim: Bool = false, low: Bool = false) {
        self.init(title: title, sub: sub, dim: dim, low: low) { EmptyView() }
    }
}

struct ErrorText: View {
    private let text: String
    init(_ text: String) { self.text = text }
    var body: some View { Text(text).font(.callout).foregroundStyle(Look.bad).fixedSize(horizontal: false, vertical: true) }
}

// MARK: states

/// A state is always a word with its own symbol, never a colour alone.
struct StateLabel: View {
    enum Kind { case ok, bad, limited, off, wait }
    var kind: Kind
    var text: String
    init(_ kind: Kind, _ text: String) { self.kind = kind; self.text = text }

    private var symbol: String {
        switch kind {
        case .ok: "checkmark.circle"
        case .bad: "exclamationmark.circle"
        case .limited: "exclamationmark.triangle"
        case .off: "minus.circle"
        case .wait: "clock"
        }
    }
    private var tint: Color {
        switch kind {
        case .ok: Look.ok
        case .bad: Look.bad
        case .limited: Look.warn
        case .off, .wait: Look.quiet
        }
    }

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: symbol).foregroundStyle(tint).accessibilityHidden(true)
            Text(text).foregroundStyle(kind == .off || kind == .wait ? Look.quiet : Look.text)
        }
        .font(.body)
    }
}

/// Something runs. With Reduce Motion the words stand alone.
struct BusyLabel: View {
    var text: String
    @Environment(\.accessibilityReduceMotion) private var still
    var body: some View {
        HStack(spacing: 5) {
            if !still { ProgressView().controlSize(.mini).accessibilityHidden(true) }
            Text(text).font(.body).foregroundStyle(Look.quiet)
        }
    }
}

/// How the last change of a row went, and the button that helps. The reason of a failure is in the row's text.
struct SaveLabel: View {
    @ObservedObject var model: SettingsModel
    var row: RowID

    var body: some View {
        switch model.notes[row] {
        case .saving(slow: true): Text("Saving…").font(.body).foregroundStyle(Look.quiet)
        case .saved: StateLabel(.ok, "Saved")
        case .failed(_, show: true): PushButton("Show \(model.fileName(row))") { model.show(row) }
        case .failed: PushButton("Try again") { model.tryAgain(row) }
        case .unconfirmed: PushButton("Check again") { model.checkAgain(row) }
        case .saving, nil: EmptyView()
        }
    }
}

extension SettingsModel {
    /// The red text of a row, if it has one.
    func fault(_ row: RowID) -> String? {
        switch notes[row] {
        case .failed(let why, _): why
        case .unconfirmed: SettingsModel.unconfirmedText
        default: nil
        }
    }

    func fileName(_ row: RowID) -> String { row.file(.standard()).lastPathComponent }
}

/// 12 bars. With Reduce Motion a word.
struct LevelMeter: View {
    @ObservedObject var level: MicLevel
    @Environment(\.accessibilityReduceMotion) private var still

    private var lit: Int { Int((level.value * 12).rounded()) }
    private var words: String { lit > 0 ? "Hearing sound" : "Quiet" }

    var body: some View {
        if still {
            Text(words).font(.body).foregroundStyle(Look.quiet)
        } else {
            HStack(spacing: 2) {
                ForEach(0..<12, id: \.self) { i in
                    RoundedRectangle(cornerRadius: 2).fill(i < lit ? Look.ok : Look.meterOff).frame(width: 4, height: 12)
                }
            }
            .accessibilityElement()
            .accessibilityLabel(words)
        }
    }
}

// MARK: controls

private struct ButtonLook: ButtonStyle {
    var accent = false
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration c: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
        c.label
            .font(accent ? .body.weight(.medium) : .body)
            .foregroundStyle(accent ? .white : Look.text)
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.vertical, 3)
            .frame(minHeight: 24)
            .background { shape.fill(accent ? Look.accent : Look.button).shadow(color: .black.opacity(accent ? 0 : 0.12), radius: 0.5, y: 0.5) }
            .overlay { shape.strokeBorder(accent ? .clear : Look.buttonEdge, lineWidth: 0.5) }
            .overlay { shape.fill(.black.opacity(c.isPressed ? 0.12 : 0)) }
            .contentShape(shape)
            .contentShape(.focusEffect, shape)
            .opacity(enabled ? 1 : 0.45)
    }
}

struct PushButton: View {
    private let title: String
    private let accent: Bool
    private let act: () -> Void
    init(_ title: String, accent: Bool = false, act: @escaping () -> Void) {
        self.title = title
        self.accent = accent
        self.act = act
    }
    var body: some View { Button(title, action: act).buttonStyle(ButtonLook(accent: accent)) }
}

/// A button that opens a menu. `value`: a pop-up button, which shows what is picked.
struct MenuButton<Items: View>: View {
    var name: String
    var value: String?
    /// The longest text it shows before it ends with "…".
    var widest: CGFloat = 190
    @ViewBuilder var items: Items

    var body: some View {
        Menu { items } label: {
            HStack(spacing: 6) {
                Text(value ?? name).truncationMode(.tail)
                if value != nil { Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .medium)).accessibilityHidden(true) }
            }
        }
        .menuStyle(.button)
        .menuIndicator(.hidden)
        .buttonStyle(ButtonLook())
        .frame(maxWidth: widest)
        .fixedSize()
        .accessibilityLabel(name)
        .accessibilityValue(value ?? "")
        .help(value ?? "")
    }
}

/// A pop-up of texts with a check mark at the picked one.
struct PopUp<Value: Hashable>: View {
    var name: String
    var shown: String
    var picked: Value
    var choices: [(value: Value, title: String)]
    var pick: (Value) -> Void

    var body: some View {
        MenuButton(name: name, value: shown) {
            Picker(name, selection: Binding(get: { picked }, set: { pick($0) })) {
                ForEach(choices, id: \.value) { Text($0.title).tag($0.value) }
            }
            .pickerStyle(.inline)
            .labelsHidden()
        }
    }
}

/// The system's switch when it is off has a track that is too faint on the grey groups, so this one draws its own.
struct SwitchControl: View {
    var name: String
    var on: Bool
    var set: (Bool) -> Void
    @Environment(\.isEnabled) private var enabled

    init(_ name: String, _ on: Bool, set: @escaping (Bool) -> Void) {
        self.name = name
        self.on = on
        self.set = set
    }

    var body: some View {
        Button { set(!on) } label: {
            Capsule().fill(on ? Look.accent : Look.track)
                .overlay(alignment: on ? .trailing : .leading) {
                    Capsule().fill(.white).shadow(color: .black.opacity(0.25), radius: 1, y: 0.5).frame(width: 23, height: 16).padding(2)
                }
                .frame(width: 40, height: 20)
                .contentShape(.focusEffect, Capsule())
        }
        .buttonStyle(.plain)
        .compositingGroup()   // the knob stays visible on a faded track
        .opacity(enabled ? 1 : 0.45)
        .accessibilityRepresentation { Toggle(name, isOn: Binding(get: { on }, set: { set($0) })).disabled(!enabled) }
    }
}

struct RadioControl: View {
    var name: String
    var on: Bool
    var pick: () -> Void
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Button(action: pick) {
            Circle().fill(on ? Look.accent : Look.button)
                .overlay { if on { Circle().fill(.white).frame(width: 6, height: 6) } else { Circle().strokeBorder(Look.track, lineWidth: 1) } }
                .frame(width: 16, height: 16)
                .contentShape(.focusEffect, Circle())
        }
        .buttonStyle(.plain)
        .opacity(enabled ? 1 : 0.45)
        .accessibilityLabel(name)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

struct RemoveButton: View {
    /// "Remove Passwords from ignored apps"
    var name: String
    var act: () -> Void
    var body: some View {
        Button(action: act) {
            Image(systemName: "minus.circle").font(.system(size: 14)).foregroundStyle(Look.quiet).frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(name)
        .help(name)
    }
}

extension View {
    /// The plate of a text field or text area. The plain fields draw no focus ring of their own.
    func fieldPlate(focused: Bool) -> some View {
        background(Look.field, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            .overlay { RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(Look.fieldEdge, lineWidth: 0.5) }
            .focusRing(focused)
    }

    func focusRing(_ on: Bool) -> some View {
        overlay {
            if on {
                RoundedRectangle(cornerRadius: 6, style: .continuous).inset(by: -1.5).stroke(Color(nsColor: .keyboardFocusIndicatorColor), lineWidth: 3)
            }
        }
    }
}
