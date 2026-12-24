// Draws a made-up screen of the speed bench for the model: one `screen` message as JSON per line in, one JPEG as
// base64 per line out. Off screen, no window. Built by scripts/compare.py with `swiftc -O`.
import AppKit
import CoreText
import ImageIO
import UniformTypeIdentifiers

func text(_ s: String, _ c: CGContext, _ x: CGFloat, _ y: CGFloat, _ size: CGFloat, _ color: CGColor, width: CGFloat) {
    let font = CTFontCreateUIFontForLanguage(.system, size, nil)!
    let line = CTLineCreateWithAttributedString(NSAttributedString(string: s, attributes: [.font: font, NSAttributedString.Key(kCTForegroundColorAttributeName as String): color]))
    let end = CTLineCreateWithAttributedString(NSAttributedString(string: "\u{2026}", attributes: [.font: font]))
    c.textPosition = CGPoint(x: x, y: y)
    CTLineDraw(CTLineCreateTruncatedLine(line, Double(max(width, 12)), .end, end) ?? line, c)
}

func gray(_ v: CGFloat) -> CGColor { CGColor(srgbRed: v, green: v, blue: v, alpha: 1) }
let blue = CGColor(srgbRed: 0.1, green: 0.4, blue: 0.9, alpha: 1)

func draw(_ s: [String: Any]) -> String? {
    guard let w = s["width"] as? Double, let h = s["height"] as? Double, let d = s["display"] as? [String: Double], let dw = d["w"], let dh = d["h"],
          let c = CGContext(data: nil, width: Int(w), height: Int(h), bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return nil }
    c.scaleBy(x: w / dw, y: h / dh)
    c.setFillColor(gray(0.98)); c.fill(CGRect(x: 0, y: 0, width: dw, height: dh))
    c.setFillColor(gray(0.88)); c.fill(CGRect(x: 0, y: dh - 25, width: dw, height: 25))
    var x = 16.0
    for m in [s["front_app"] as? String ?? ""] + ((s["menu"] as? [String]) ?? []).dropFirst() {
        text(m, c, x, dh - 18, 13, gray(0.1), width: 100); x += Double(m.count) * 8 + 22
    }
    text(s["window_title"] as? String ?? "", c, dw / 2 - 260, dh - 38, 11, gray(0.35), width: 500)
    func box(_ r: CGRect, fill: CGColor?, line: CGColor?) {
        let p = CGPath(roundedRect: r, cornerWidth: min(6, r.width / 2), cornerHeight: min(6, r.height / 2), transform: nil)
        if let fill { c.addPath(p); c.setFillColor(fill); c.fillPath() }
        if let line { c.addPath(p); c.setStrokeColor(line); c.setLineWidth(1); c.strokePath() }
    }
    for e in s["elements"] as? [[String: Any]] ?? [] {
        guard let f = e["frame"] as? [String: Double], let role = e["role"] as? String else { continue }
        // Screen points count from the top.
        let r = CGRect(x: f["x"]!, y: dh - f["y"]! - f["h"]!, width: f["w"]!, height: f["h"]!)
        let label = e["label"] as? String ?? "", value = e["value"] as? String ?? ""
        let ink = gray((e["enabled"] as? Bool ?? true) ? 0.1 : 0.7), mid = r.midY - 5
        switch role {
        case "AXTextField", "AXTextArea", "AXSearchField", "AXComboBox":
            box(r, fill: gray(1), line: e["focused"] as? Bool == true ? blue : gray(0.7))
            text(value.isEmpty ? label : value, c, r.minX + 8, role == "AXTextArea" ? r.maxY - 20 : mid, 13, value.isEmpty ? gray(0.6) : ink, width: r.width - 16)
        case "AXCheckBox":
            box(CGRect(x: r.minX + 6, y: r.midY - 8, width: 16, height: 16), fill: gray(1), line: gray(0.4))
        case "AXHeading": text(label, c, r.minX, mid, 20, ink, width: r.width)
        case "AXImage": break
        case "AXLink": text(label, c, r.minX + 4, mid, 13, blue, width: r.width)
        case "AXButton":
            box(r, fill: gray(0.92), line: gray(0.7))
            text(label, c, r.minX + 4, mid, r.width < 60 ? 9 : 13, ink, width: r.width - 6)
        default:
            if e["selected"] as? Bool == true { box(r, fill: CGColor(srgbRed: 0.8, green: 0.88, blue: 1, alpha: 1), line: nil) }
            text(label, c, r.minX + 6, mid, 13, ink, width: r.width - 10)
        }
    }
    for t in s["drawn"] as? [[Any]] ?? [] where t.count == 5 {
        let n = t.prefix(4).compactMap { ($0 as? NSNumber)?.doubleValue }
        let r = CGRect(x: n[0], y: dh - n[1] - n[3], width: n[2], height: n[3])
        box(r, fill: gray(0.93), line: gray(0.7))
        text(t[4] as? String ?? "", c, r.minX + 6, r.midY - 5, 13, blue, width: r.width - 8)
    }
    let data = NSMutableData()
    guard let img = c.makeImage(), let to = CGImageDestinationCreateWithData(data, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(to, img, [kCGImageDestinationLossyCompressionQuality: 0.7] as CFDictionary)
    return CGImageDestinationFinalize(to) ? (data as Data).base64EncodedString() : nil
}

while let line = readLine() {
    let s = (try? JSONSerialization.jsonObject(with: Data(line.utf8))) as? [String: Any]
    print(s.flatMap(draw) ?? "")
    fflush(stdout)
}
