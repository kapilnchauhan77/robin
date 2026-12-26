import Foundation

// The rules of the provider sheet, with no window and no Keychain: which providers exist, which addresses may be used,
// what a key may look like, what the user agrees to and what each code of robind says to the user. They mirror
// crates/robind/src/{providers,http,http_model}.rs and docs/PROTOCOL.md. Nothing here logs.

/// One provider of robind's table (the ids and fixed addresses of `providers::TABLE`).
struct ProviderInfo: Equatable, Sendable {
    var id: String
    var name: String
    /// The fixed address of a built-in. For an id that takes an address of its own: the default, if there is one.
    var base: String?
    /// The user sets the address (`ollama`, `lmstudio`, `custom`, `custom-openai`).
    var ownAddress: Bool
    /// A local server: robind never sends it a key.
    var keyless: Bool
    /// The model of a pick that names none. Empty: the user names it.
    var model: String

    /// A built-in can't be allowed without its key.
    var needsKey: Bool { !ownAddress && !keyless }
}

enum ProviderRules {
    static let table: [ProviderInfo] = [
        .init(id: "anthropic", name: "Anthropic", base: "https://api.anthropic.com", ownAddress: false, keyless: false, model: "claude-haiku-5-5"),
        .init(id: "minimax", name: "MiniMax", base: "https://api.minimax.io/anthropic", ownAddress: false, keyless: false, model: "DeepSeek-Flash"),
        .init(id: "deepseek", name: "DeepSeek", base: "https://api.deepseek.com/anthropic", ownAddress: false, keyless: false, model: "deepseek-flash"),
        .init(id: "kimi", name: "Kimi", base: "https://api.moonshot.ai/anthropic", ownAddress: false, keyless: false, model: "kimi-k2.7-code-highspeed"),
        .init(id: "openrouter", name: "OpenRouter", base: "https://openrouter.ai/api", ownAddress: false, keyless: false, model: "deepseek/deepseek-v4.1-flash"),
        .init(id: "openai", name: "OpenAI", base: "https://api.openai.com/v1", ownAddress: false, keyless: false, model: "gpt-5.4-mini"),
        .init(id: "gemini", name: "Gemini", base: "https://generativelanguage.googleapis.com/v1beta/openai", ownAddress: false, keyless: false, model: "gemini-3.8-flash"),
        .init(id: "groq", name: "Groq", base: "https://api.groq.com/openai/v1", ownAddress: false, keyless: false, model: "openai/gpt-oss-120b"),
        .init(id: "ollama", name: "Ollama", base: "http://localhost:11434", ownAddress: true, keyless: true, model: "qwen3.6:27b-q4_K_M"),
        .init(id: "lmstudio", name: "LM Studio", base: "http://localhost:1234/v1", ownAddress: true, keyless: true, model: ""),
        .init(id: "custom", name: "Custom address", base: nil, ownAddress: true, keyless: false, model: ""),
        .init(id: "custom-openai", name: "Custom address (OpenAI style)", base: nil, ownAddress: true, keyless: false, model: ""),
    ]

    /// nil for an id that is not in the table: it is never offered, written or sent.
    static func info(_ id: String) -> ProviderInfo? { table.first { $0.id == id } }

    /// The Keychain item that holds the user's consent.
    static let service = "Robin provider"
    /// What the item holds when there is no key: consent for this address. The second one is the extra switch for plain
    /// `http` to another machine on the user's network (crates/robind/src/http_model.rs).
    static let consentValue = "none", networkValue = "network"

    static func account(_ id: String, _ origin: ProviderOrigin) -> String { "\(id) \(origin.canonical)" }

    // MARK: addresses

    enum Refusal: Error, Equatable, Sendable {
        case unknownProvider, fixedAddress, noAddress, badAddress, plainInternet, plainWithKey, networkSwitchOff
        case needsKey, badKey(KeyProblem), needsModel, badModel, badImages
    }

    enum KeyProblem: Equatable, Sendable { case empty, tooLong, badCharacter, reserved }

    /// The text of a key as pasted: a line break or a space at the ends is not part of it.
    static func cleanKey(_ s: String) -> String { s.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// The key as robind reads it (1 to 512 visible ASCII characters), and nothing that `security -i` would read as
    /// something else: no quote, no backslash, and not the two words that stand for consent in the same item.
    static func keyProblem(_ key: String) -> KeyProblem? {
        if key.isEmpty { return .empty }
        let bytes = Array(key.utf8)
        if bytes.count > 512 { return .tooLong }
        if !bytes.allSatisfy({ (0x21...0x7e).contains($0) && $0 != 0x22 && $0 != 0x27 && $0 != 0x5c }) { return .badCharacter }
        if key == consentValue || key == networkValue { return .reserved }
        return nil
    }

    /// A model name as robind reads it: no space or control character.
    static func modelOK(_ s: String) -> Bool { !s.isEmpty && s.count <= 200 && !s.contains { $0.isWhitespace || $0.isNewline || $0.unicodeScalars.contains { $0.properties.generalCategory == .control } } }

    /// What the user typed, ready to write, and what it means.
    struct Plan: Equatable, Sendable {
        var info: ProviderInfo
        var origin: ProviderOrigin
        /// For `base_url` of the file. nil: the address is fixed, or the default stands.
        var baseURL: String?
        var model: String?
        var images: String
        /// The key to write, nil for none.
        var key: String?
        /// Plain `http` to another machine on the network, with the extra switch on.
        var networkConsent: Bool
        var account: String { ProviderRules.account(info.id, origin) }
    }

    /// The form as the user left it, or the first thing that makes it unusable.
    static func plan(id: String, address: String, model: String, images: String, key: String, network: Bool) -> Result<Plan, Refusal> {
        guard let info = info(id) else { return .failure(.unknownProvider) }
        let typed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        var baseURL: String?
        let origin: ProviderOrigin
        if info.ownAddress {
            if typed.isEmpty {
                guard let base = info.base, let o = ProviderOrigin.parse(base) else { return .failure(.noAddress) }
                origin = o
            } else {
                guard let o = ProviderOrigin.parse(ProviderOrigin.lowerScheme(typed)) else { return .failure(.badAddress) }
                origin = o
                baseURL = ProviderOrigin.lowerScheme(typed)
            }
        } else {
            guard typed.isEmpty else { return .failure(.fixedAddress) }
            guard let base = info.base, let o = ProviderOrigin.parse(base) else { return .failure(.unknownProvider) }
            origin = o
        }
        let cleanKey = cleanKey(key)
        var keyToWrite: String?
        if !cleanKey.isEmpty {
            if info.keyless { return .failure(.badKey(.empty)) }
            if let p = keyProblem(cleanKey) { return .failure(.badKey(p)) }
            keyToWrite = cleanKey
        }
        var networkConsent = false
        if !origin.tls {
            switch origin.place {
            case .internet: return .failure(.plainInternet)
            case .thisMac: if keyToWrite != nil { return .failure(.plainWithKey) }
            case .network:
                if keyToWrite != nil { return .failure(.plainWithKey) }
                guard network else { return .failure(.networkSwitchOff) }
                networkConsent = true
            }
        }
        let name = model.trimmingCharacters(in: .whitespacesAndNewlines)
        if !name.isEmpty && !modelOK(name) { return .failure(.badModel) }
        guard ["auto", "on", "off"].contains(images) else { return .failure(.badImages) }
        return .success(Plan(info: info, origin: origin, baseURL: baseURL, model: name.isEmpty ? nil : name, images: images, key: keyToWrite, networkConsent: networkConsent))
    }

    /// What the user reads for a refusal.
    static func text(_ r: Refusal, name: String) -> String {
        switch r {
        case .unknownProvider: "Robin doesn’t know this provider."
        case .fixedAddress: "\(name) has a fixed address."
        case .noAddress: "Enter the address of the server."
        case .badAddress: "Enter an address like https://host or http://localhost:11434, without a user name, password or query."
        case .plainInternet: "Plain http works only on this Mac or on your network. Use https for this address."
        case .plainWithKey: "A key is never sent over plain http. Use https, or remove the key."
        case .networkSwitchOff: "Turn on “Others on this network can read your screen” to use plain http here, without a key."
        case .needsKey: "\(name) needs a key."
        case .badKey(.empty): "Paste the key."
        case .badKey(.tooLong): "That key is longer than Robin can use."
        case .badKey(.badCharacter): "Robin can’t use a key with a space, a quote or a backslash. Paste it again."
        case .badKey(.reserved): "That is not a key."
        case .needsModel: "Name a model first."
        case .badModel: "A model name has no space."
        case .badImages: "Pick Automatic, On or Off for pictures."
        }
    }

    // MARK: what the user agrees to

    /// The sentence beside Save. It names the exact destination, as the Keychain item does.
    static func consent(_ origin: ProviderOrigin) -> String {
        let to = origin.canonical
        let who = switch origin.place {
        case .thisMac: "a program on this Mac"
        case .network: "another machine on your network"
        case .internet: "a server on the internet"
        }
        return "Robin will send your requests and what is on your screen to \(to), \(who), whenever a task or answer uses this provider."
    }

    // MARK: what robind says

    /// A short state for the row, and its kind.
    static func rowState(_ code: String) -> (kind: StateLabel.Kind, text: String) {
        switch code {
        case "ready": (.ok, "Ready")
        case "no_key": (.off, "Needs a key")
        case "not_approved": (.off, "Not allowed yet")
        case "bad_key": (.bad, "Key refused")
        case "no_model": (.bad, "Unknown model")
        case "no_images": (.bad, "Can’t see pictures")
        case "tls": (.bad, "No secure connection")
        case "too_large": (.bad, "Screen too big")
        case "no_credit": (.limited, "No credit")
        case "limit": (.limited, "At its limit")
        case "overloaded": (.limited, "Busy")
        case "offline": (.limited, "Can’t reach it")
        case "not_running": (.limited, "Not running")
        default: (.bad, "Can’t be used")
        }
    }

    /// The sentence of a code (docs/PROTOCOL.md). `host` is the host of the address in use, for `not_approved`.
    static func sentence(_ code: String, name: String, host: String?) -> String {
        switch code {
        case "no_key": "\(name) needs a key."
        case "bad_key": "\(name) refused the key."
        case "not_approved": "You haven’t allowed Robin to send your screen to \(host ?? "this address")."
        case "no_credit": "Your \(name) account has no credit left."
        case "limit": "\(name) is at its limit."
        case "offline": "I can’t reach \(name)."
        case "not_running": "\(name) isn’t running."
        case "no_model": "\(name) doesn’t know that model."
        case "no_images": "This model can’t see pictures."
        case "overloaded": "\(name) is busy."
        case "tls": "Couldn’t make a secure connection to \(name)."
        case "too_large": "The screen was too big for this model."
        default: "Robin couldn’t use \(name)."
        }
    }

    /// What the sheet offers beside a failed test or list. nil: only the words.
    enum Next: Equatable, Sendable { case key, review, again, model }
    static func next(_ code: String) -> Next? {
        switch code {
        case "no_key", "bad_key": .key
        case "not_approved": .review
        case "offline", "not_running", "tls": .again
        case "no_model", "no_images", "too_large": .model
        default: nil
        }
    }
}

// MARK: the address

/// Scheme, host and port of an address, as `http::Origin` has them.
struct ProviderOrigin: Equatable, Sendable {
    enum Place: String, Sendable { case thisMac = "this_mac", network, internet }

    var tls: Bool
    /// Lower case, without the brackets of an IPv6 address.
    var host: String
    var port: Int
    var base: String

    /// `https://api.example.com:443`: the Keychain account names it this way, and so does `settings_state`.
    var canonical: String {
        "\(tls ? "https" : "http")://\(host.contains(":") ? "[\(host)]" : host):\(port)"
    }

    var place: Place {
        let h = String(host.reversed().drop { $0 == "." }.reversed())
        if let v4 = Self.v4(h) { return Self.place(v4: v4) }
        if let v6 = Self.v6(h) { return Self.place(v6: v6) }
        if h == "localhost" || h.hasSuffix(".localhost") { return .thisMac }
        let local = [".local", ".lan", ".home.arpa", ".internal", ".localdomain", ".intranet"].contains { h.hasSuffix($0) }
        return local || !h.contains(".") ? .network : .internet
    }

    /// The scheme in lower case: a pasted address may start with `HTTPS://`.
    static func lowerScheme(_ s: String) -> String {
        guard let r = s.range(of: "://") else { return s }
        return s[..<r.lowerBound].lowercased() + s[r.lowerBound...]
    }

    static func parse(_ url: String) -> ProviderOrigin? {
        let tls: Bool, rest: Substring
        if url.hasPrefix("https://") { (tls, rest) = (true, url.dropFirst(8)) }
        else if url.hasPrefix("http://") { (tls, rest) = (false, url.dropFirst(7)) }
        else { return nil }
        let bytes = Array(url.utf8)
        guard bytes.count <= 500, bytes.allSatisfy({ (0x21...0x7e).contains($0) }), !url.contains(where: { "@?#\\\"".contains($0) }) else { return nil }
        let authority: Substring, path: Substring
        if let slash = rest.firstIndex(of: "/") { (authority, path) = (rest[..<slash], rest[rest.index(after: slash)...]) } else { (authority, path) = (rest, "") }
        var host: Substring, port: Substring?
        if authority.hasPrefix("[") {
            guard let close = authority.firstIndex(of: "]") else { return nil }
            host = authority[authority.index(after: authority.startIndex)..<close]
            let after = authority[authority.index(after: close)...]
            if after.isEmpty { port = nil } else {
                guard after.hasPrefix(":") else { return nil }
                port = after.dropFirst()
            }
        } else if let colon = authority.lastIndex(of: ":") {
            host = authority[..<colon]
            port = authority[authority.index(after: colon)...]
        } else { host = authority; port = nil }
        let number: Int
        if let port {
            guard !port.isEmpty, port.count <= 5, port.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(port), (1...65535).contains(n) else { return nil }
            number = n
        } else { number = tls ? 443 : 80 }
        let h = host.lowercased()
        let name = h.utf8.allSatisfy { ($0 >= 0x30 && $0 <= 0x39) || ($0 >= 0x61 && $0 <= 0x7a) || $0 == 0x2d || $0 == 0x2e }
        let ok = !h.isEmpty && (v4(h) != nil || v6(h) != nil || name && !h.hasPrefix(".") && !h.hasPrefix("-"))
        guard ok else { return nil }
        let trimmed = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return ProviderOrigin(tls: tls, host: h, port: number, base: trimmed.isEmpty ? "" : "/" + trimmed)
    }

    private static func v4(_ s: String) -> [UInt8]? {
        var a = in_addr()
        guard inet_pton(AF_INET, s, &a) == 1 else { return nil }
        return withUnsafeBytes(of: &a) { Array($0) }
    }

    private static func v6(_ s: String) -> [UInt8]? {
        var a = in6_addr()
        guard inet_pton(AF_INET6, s, &a) == 1 else { return nil }
        return withUnsafeBytes(of: &a) { Array($0) }
    }

    private static func place(v4 o: [UInt8]) -> Place {
        if o[0] == 127 { return .thisMac }
        let private10 = o[0] == 10, private172 = o[0] == 172 && (16...31).contains(o[1]), private192 = o[0] == 192 && o[1] == 168
        let linkLocal = o[0] == 169 && o[1] == 254, unspecified = o == [0, 0, 0, 0], cgnat = o[0] == 100 && o[1] & 0xc0 == 64
        return private10 || private172 || private192 || linkLocal || unspecified || cgnat ? .network : .internet
    }

    private static func place(v6 o: [UInt8]) -> Place {
        if o == [UInt8](repeating: 0, count: 15) + [1] { return .thisMac }
        if o[0..<10].allSatisfy({ $0 == 0 }) && o[10] == 0xff && o[11] == 0xff { return place(v4: Array(o[12..<16])) }
        if o.allSatisfy({ $0 == 0 }) || o[0] & 0xfe == 0xfc || (o[0] == 0xfe && o[1] & 0xc0 == 0x80) { return .network }
        return .internet
    }
}
