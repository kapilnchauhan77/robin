import Foundation

// The writes of the "Robin provider" Keychain items (docs/PROTOCOL.md, "settings.json and the Keychain"). The app writes
// them and robind reads them. The key goes to the stdin of `/usr/bin/security -i` as robind does for its memory key,
// never into an argument, an environment variable, a file or a log. The value of an item is the key, `none` (consent
// for an address) or `network` (consent for plain http to a machine on the user's network).

enum KeychainFailure: Error, Equatable, Sendable {
    /// `/usr/bin/security` did not start.
    case unavailable
    /// It ran longer than the limit and was stopped.
    case timeout
    /// It said no: the user refused, the Keychain is locked, or the item can't be changed. The exit code, nothing else.
    case refused(Int32)
    /// The account or the value could be read by `security -i` as more than one word, so nothing was sent to it.
    case unsafe
}

protocol ProviderKeychain: Sendable {
    /// Writes or replaces the item. The value must have passed `ProviderRules.keyProblem`, or be one of the two words.
    func put(account: String, value: String) throws
    /// Deletes the item. An item that is not there counts as deleted.
    func remove(account: String) throws
}

/// `security -i`, with the running of the program as the only thing that can be replaced.
struct SecurityKeychain: ProviderKeychain {
    /// Starts the program with these arguments and this standard input, and gives its exit code.
    var run: @Sendable ([String], Data) throws -> Int32 = SecurityKeychain.runSecurity

    /// An account is one quoted word: no quote, backslash or line break, and only visible characters and spaces.
    static func safe(account: String) -> Bool {
        !account.isEmpty && account.utf8.allSatisfy { ($0 >= 0x20 && $0 <= 0x7e) && $0 != 0x22 && $0 != 0x5c }
    }

    /// `security` says 44 for an item that is not there.
    static let notFound: Int32 = 44

    func put(account: String, value: String) throws {
        guard Self.safe(account: account), value == ProviderRules.consentValue || value == ProviderRules.networkValue || ProviderRules.keyProblem(value) == nil else { throw KeychainFailure.unsafe }
        // -U: the same address with a new key replaces its item. The account holds one space and is quoted.
        let line = "add-generic-password -U -s \"\(ProviderRules.service)\" -a \"\(account)\" -w \(value)\n"
        let code = try run(["-i"], Data(line.utf8))
        if code != 0 { throw KeychainFailure.refused(code) }
    }

    func remove(account: String) throws {
        guard Self.safe(account: account) else { throw KeychainFailure.unsafe }
        let line = "delete-generic-password -s \"\(ProviderRules.service)\" -a \"\(account)\"\n"
        let code = try run(["-i"], Data(line.utf8))
        if code != 0 && code != SecurityKeychain.notFound { throw KeychainFailure.refused(code) }
    }

    /// The real program. Its environment is empty and its output is thrown away: it holds nothing of the key.
    static let runSecurity: @Sendable ([String], Data) throws -> Int32 = { args, input in
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/security")
        p.arguments = args
        p.environment = [:]
        let stdin = Pipe()
        p.standardInput = stdin
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        let done = DispatchSemaphore(value: 0)
        p.terminationHandler = { _ in done.signal() }
        do { try p.run() } catch { throw KeychainFailure.unavailable }
        try? stdin.fileHandleForWriting.write(contentsOf: input)
        try? stdin.fileHandleForWriting.close()
        if done.wait(timeout: .now() + 10) == .timedOut {
            p.terminate()
            throw KeychainFailure.timeout
        }
        return p.terminationStatus
    }
}
