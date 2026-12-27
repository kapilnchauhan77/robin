import Foundation

@main
struct ReviewDictationUseTests {
    @MainActor static func main() {
        let cases: [(text: String, status: String?, suffix: String?)] = [
            ("The sample is ready.", nil, " The sample is ready."),
            ("", "Enter text to use in Robin.", nil),
            (" \n \r\n ", "Enter text to use in Robin.", nil),
            (String(repeating: "a", count: BarText.limit),
             "Enter a shorter transcript to use it in Robin, or choose Copy.", nil),
            ("  The sample\nis ready now.  ", nil, " The sample is ready now.")
        ]
        var failures = 0
        var transfers: [String] = []
        for (index, edit) in cases.enumerated() {
            let before = transfers.count
            let status = ReviewDictationPanel.useText(edit.text) { draft in
                transfers.append(draft.suffix)
                return true
            }
            let sent = transfers.dropFirst(before)
            if status != edit.status || !sent.elementsEqual([edit.suffix].compactMap({ $0 })) {
                print("FAIL: review use case \(index + 1), status mismatch: \(status != edit.status), transfer count: \(sent.count)")
                failures += 1
            }
        }
        guard failures == 0 else { exit(1) }
        print("Review use checks passed: \(cases.count)")
    }
}
