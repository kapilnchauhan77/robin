import AppKit

@main
struct TabFocusCaptureTests {
    @MainActor static func main() {
        let box = Reply()
        let look = ScreenLook(daemon: Daemon(), fixedImage: nil)
        look.answer = { box.message = $0 }
        look.walk = { _, _ in fatalError("Unexpected accessibility walk") }
        look.picture = { _, _, _, _ in fatalError("Unexpected picture") }
        let frame = CGRect(x: 0, y: 0, width: 800, height: 600)
        let window = ScreenWindow(id: 209, pid: 41, frame: frame)
        var windowReads = 0
        look.windows = { windowReads += 1; return [window] }
        look.frontPid = { 41 }
        look.accessibilityTrusted = { true }
        look.names = { _ in AppNames(name: "Safari", bundleID: "com.example.Tabbed") }
        let request: [String: Any] = ["task": "h1", "picture": "no", "front_window": true]
        func capture(exclude: [String] = []) -> [String: Any] {
            box.message = nil
            look.capture(id: "h1.c1", ax: true, exclude: exclude, look: TaskLook(request))
            // The legacy capture queues its walk on this actor. Fail before yielding to its desktop calls.
            guard let reply = box.message else {
                print("Expected a synchronous front-window reply")
                exit(1)
            }
            return reply
        }
        let reply = capture()
        precondition(windowReads == 1)
        precondition(reply["id"] as? String == "h1.c1" && reply["task"] as? String == "h1" && reply["snapshot"] as? String == "front_window")
        precondition(reply["pid"] as? Int == 41 && reply["window"] as? Int == 209)
        precondition(reply["front_app"] as? String == "Safari" && reply["bundle_id"] as? String == "com.example.Tabbed")
        precondition(reply["alert"] as? Bool == false)
        precondition(reply["image_b64"] == nil && reply["elements"] == nil && reply["running"] == nil)

        precondition(capture(exclude: ["Safari"])["error"] as? String == "ignored_app")
        look.windows = { [ScreenWindow(id: 213, pid: 42, owner: "SecurityAgent", frame: frame), window] }
        precondition(capture()["alert"] as? Bool == true)
        look.windows = { [] }
        precondition(capture()["error"] as? String == "changed")
        look.windows = { [window] }
        var frontReads = 0
        look.frontPid = { frontReads += 1; return frontReads == 1 ? 41 : 42 }
        precondition(capture()["error"] as? String == "changed")
        look.accessibilityTrusted = { false }
        precondition(capture()["ax_error"] as? String == "denied")

        for different: [String: Any] in [
            ["front_window": false], ["front_window": 1], ["picture": "auto"], ["picture": NSNull()],
            ["settle": ["stable": false]], ["settle": "bad"], ["width": 1280], ["task": ""], ["task": "dot"],
        ] {
            precondition(!TaskLook(request.merging(different) { _, value in value }).allowsFrontWindow(id: "h1.c1"))
        }
        precondition(!TaskLook(request).allowsFrontWindow(id: "h2.c1"))
        precondition(!TaskLook(request).allowsFrontWindow(id: "h1.c0"))
        precondition(!TaskLook(["task": "h1", "picture": "no"]).allowsFrontWindow(id: "h1.c1"))
        print("Front-window capture cases passed")
    }

    private final class Reply: @unchecked Sendable {
        private let lock = NSLock()
        private var stored: [String: Any]?
        var message: [String: Any]? {
            get { lock.withLock { stored } }
            set { lock.withLock { stored = newValue } }
        }
    }
}
