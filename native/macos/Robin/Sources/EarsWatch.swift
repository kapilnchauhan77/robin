import Foundation

/// Why Robin can't hear, from what `Ears` says. nil: it can, or the microphone started a moment ago.
@MainActor
final class EarsWatch {
    /// The microphone may take this long to start before the user is told, in seconds.
    var patience = 3.0
    var changed: (String?) -> Void = { _ in }
    static let notReady = "The microphone is not ready yet"

    /// What `onProblem` said last.
    private(set) var problem: String?
    /// A fault that only the status has, or `notReady`.
    private var fault: String?
    /// Runs from the first "Starting" or "Switching" until sound arrives.
    private var starting: Task<Void, Never>?

    func status(_ s: String) {
        switch s {
        case "Starting microphone", "Switching microphone":
            // Said again every 0.25 to 2 s while it does not work: that is no news, and a fault stays until sound arrives.
            if fault == nil, starting == nil { wait() }
        case "No microphone", "Microphone unavailable", "Speech recognition stopped", "Speech model unavailable":
            settle(s)
        case "Paused": settle(nil)
        case let s where s.hasPrefix("Listening"): settle(nil)
        default: break
        }
        changed(problem ?? fault)
    }

    func hasProblem(_ p: String?) {
        problem = p
        // Sound may have come all the time that this problem lasted, and `Ears` says so now.
        if p == nil, fault == EarsWatch.notReady { fault = nil; wait() }
        changed(problem ?? fault)
    }

    private func settle(_ f: String?) {
        starting?.cancel()
        starting = nil
        fault = f
    }

    private func wait() {
        starting = Task { [weak self, patience] in
            try? await Task.sleep(for: .seconds(patience))
            guard !Task.isCancelled, let self else { return }
            settle(EarsWatch.notReady)
            changed(problem ?? fault)
        }
    }
}
