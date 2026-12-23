import CryptoKit
import Foundation

/// ~/Robin/settings.json, and the atomic write that every file of the settings window uses. Only the app writes these
/// files. robind reads them. Nothing here logs a value, a name or a path.
enum SettingsFile {
    enum Problem: Error { case notText, notJSON, tooBig }

    /// robind reads no more than this.
    static let limit = 65_536
    /// The call that puts the bytes on the disk. A test makes it fail.
    nonisolated(unsafe) static var sync: (Int32) -> Int32 = { fsync($0) }

    /// The first 16 hex digits of the SHA-256: robind names the version it uses this way.
    static func rev(_ data: Data) -> String {
        String(SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined().prefix(16))
    }

    /// nil only when nothing is there. A link to nothing, no permission or text that is not UTF-8 is an error, so a file
    /// that can't be read is never taken for an empty one and written over.
    static func text(_ url: URL) throws -> (text: String, rev: String)? {
        if missing(url) { return nil }
        let data = try Data(contentsOf: url)
        guard let s = String(validating: data, as: UTF8.self) else { throw Problem.notText }
        return (s, rev(data))
    }

    /// No file reads as no settings, with an empty `rev`.
    static func read(_ url: URL) throws -> (json: [String: Any], rev: String) {
        guard let (text, rev) = try text(url) else { return ([:], "") }
        guard text.utf8.count <= limit else { throw Problem.tooBig }
        guard let json = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] else { throw Problem.notJSON }
        return (json, rev)
    }

    /// Changes one key of the file as it is now and keeps every other key. Returns the new `rev`.
    static func set(_ key: String, _ value: Any, at url: URL) throws -> String {
        var json = try read(url).json
        json[key] = value
        return try save(json, to: url)
    }

    private static func save(_ json: [String: Any], to url: URL) throws -> String {
        guard JSONSerialization.isValidJSONObject(json) else { throw Problem.notJSON }
        var data = try JSONSerialization.data(withJSONObject: json, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
        data.append(10)
        guard data.count <= limit else { throw Problem.tooBig }
        try write(data, to: url, mode: 0o600)
        return rev(data)
    }

    /// All or nothing: the bytes go to a new file in the same folder, which then takes the old one's place. A link stays
    /// a link. `mode` nil keeps the old file's permissions (0600 for a new file).
    static func write(_ data: Data, to url: URL, mode: mode_t?) throws {
        var path = url.path
        var perm = mode
        if missing(url) {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
                                                    attributes: [.posixPermissions: 0o700])
        } else {
            // Fails for a link to nothing: the link is the user's, so it is not replaced.
            guard let real = realpath(path, nil) else { throw lastError() }
            path = String(cString: real)
            free(real)
            var old = stat()
            try check(stat(path, &old))
            perm = mode ?? (old.st_mode & 0o7777)
        }
        let p = path as NSString
        let tmp = p.deletingLastPathComponent + "/.\(p.lastPathComponent).robin-tmp-\(UUID().uuidString)"
        let fd = open(tmp, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
        try check(fd)
        do {
            defer { close(fd) }
            try data.withUnsafeBytes { raw in
                var off = 0
                while off < raw.count {
                    let n = Darwin.write(fd, raw.baseAddress! + off, raw.count - off)
                    if n < 0 && errno == EINTR { continue }
                    try check(Int32(clamping: n))
                    off += n
                }
            }
            try check(sync(fd))
            if let perm { try check(fchmod(fd, perm)) }
            try check(rename(tmp, path))
        } catch {
            unlink(tmp)
            throw error
        }
    }

    /// The first settings.json, written before robind starts, so that nothing changes for someone who used Robin before
    /// there was one. A new user gets an empty object. `ambientHelp`: what the menu saved in UserDefaults, nil when it
    /// never did. False when the write failed: the next launch tries again.
    @discardableResult
    static func firstRun(at url: URL, support: URL, ambientHelp: Bool?) -> Bool {
        guard missing(url) else { return true }
        func has(_ name: String) -> Bool { FileManager.default.fileExists(atPath: support.appendingPathComponent(name).path) }
        let quiet = has("voice_off")
        var json: [String: Any] = [:]
        if ambientHelp != nil || quiet || has("audit.jsonl") {
            json["ambient_help"] = ambientHelp ?? false
            json["notification_summaries"] = true   // they always ran before
            if quiet { json["speak_answers"] = false }
        }
        do { _ = try save(json, to: url) } catch {
            log("first settings not written (\((error as NSError).code))")
            return false
        }
        // The key says it now. Kept until here, so a failed write loses nothing.
        if quiet { try? FileManager.default.removeItem(at: support.appendingPathComponent("voice_off")) }
        log("first settings written keys=\(json.count)")
        return true
    }

    private static func missing(_ url: URL) -> Bool {
        var st = stat()
        return lstat(url.path, &st) != 0 && errno == ENOENT
    }

    private static func lastError() -> POSIXError { POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    private static func check(_ result: Int32) throws { if result < 0 { throw lastError() } }
}
