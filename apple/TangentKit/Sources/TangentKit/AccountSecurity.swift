import Foundation

/// One signed-in session (`GET /api/sessions`, SEC-08).
public struct SessionInfo: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var current: Bool
    /// `email`, `invite`, `join`, `passkey`, `google` or `other`.
    public var method: String
    public var deviceName: String?
    /// "Tangent for macOS", "Safari on macOS", …
    public var client: String
    public var userAgent: String?
    public var ip: String?
    public var country: String?
    public var createdAt: String
    public var lastUsedAt: String?
    public var expiresAt: String?

    enum CodingKeys: String, CodingKey {
        case id, current, method, client, ip, country
        case deviceName = "device_name", userAgent = "user_agent", createdAt = "created_at", lastUsedAt = "last_used_at", expiresAt = "expires_at"
    }

    public init(id: String, current: Bool = false, method: String = "email", deviceName: String? = nil, client: String, userAgent: String? = nil,
                ip: String? = nil, country: String? = nil, createdAt: String, lastUsedAt: String? = nil, expiresAt: String? = nil) {
        self.id = id; self.current = current; self.method = method; self.deviceName = deviceName; self.client = client; self.userAgent = userAgent
        self.ip = ip; self.country = country; self.createdAt = createdAt; self.lastUsedAt = lastUsedAt; self.expiresAt = expiresAt
    }
}

/// A passkey on your account (SEC-03).
public struct PasskeyInfo: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var name: String
    public var createdAt: String
    public var lastUsedAt: String?
    enum CodingKeys: String, CodingKey { case id, name, createdAt = "created_at", lastUsedAt = "last_used_at" }
    public init(id: String, name: String, createdAt: String, lastUsedAt: String? = nil) {
        self.id = id; self.name = name; self.createdAt = createdAt; self.lastUsedAt = lastUsedAt
    }
}

/// The workspace's IP allowlist (SEC-05).
public struct IPAllowlist: Decodable, Sendable, Equatable {
    public var enabled: Bool
    public var ranges: [String]
    public var yourIp: String?
    enum CodingKeys: String, CodingKey { case enabled, ranges, yourIp = "your_ip" }
}

/// What a server offers on its connect screen (`GET /api/auth/methods`).
public struct SignInMethods: Decodable, Sendable, Equatable {
    public var email: Bool
    public var google: Bool
    public var passkey: Bool
    public var passkeyPage: String?
    public var googleStart: String?
    /// Single sign-on (SEC-11): on when an identity provider is set up and SAML is on.
    public var saml: Bool?
    public var samlStart: String?
    /// The launch wizard "On a server of its own" opens (`LaunchLink`), when the server names one.
    public var launchUrl: String?
    enum CodingKeys: String, CodingKey { case email, google, passkey, saml, passkeyPage = "passkey_page", googleStart = "google_start", samlStart = "saml_start", launchUrl = "launch_url" }

    /// Whether the connect screen offers "Continue with single sign-on": only when the server
    /// lists SAML as on, with the page that starts it.
    public var offersSingleSignOn: Bool { saml == true && !(samlStart ?? "").isEmpty }
}

/// Wording and checks for Settings › Security & access, kept out of the views so they are tested.
/// A section of the security settings pages.
public enum SecuritySection: String, CaseIterable, Sendable {
    case passkeys, sessions, logOut, ipRestrictions, authentication

    public var title: String {
        switch self {
        case .passkeys: "Passkeys"
        case .sessions: "Sessions"
        case .logOut: "Log out"
        case .ipRestrictions: "IP restrictions"
        case .authentication: "Authentication"
        }
    }
}

/// Which sections each security page shows: my own sign-in under Account ›
/// Security & access, the workspace's access rules under Administration › Security (admins only).
public enum SecurityPages {
    /// Account › Security & access. Once this device's session has ended, only sessions (which
    /// say so) and Log out.
    public static func account(ended: Bool) -> [SecuritySection] { ended ? [.sessions, .logOut] : [.passkeys, .sessions, .logOut] }

    /// Settings › Security, for workspace admins.
    /// Authentication (allowed methods, SAML and SCIM, configured on Settings › Identity) comes
    /// first.
    public static func workspace(isAdmin: Bool) -> [SecuritySection] { isAdmin ? [.authentication, .ipRestrictions] : [] }
}

public enum SecurityRules {
    /// The row title: the device's name when the app sent one, else the client.
    public static func title(_ s: SessionInfo) -> String {
        if let d = s.deviceName, !d.isEmpty { return d }
        return s.client
    }

    /// "Tangent for macOS · 203.0.113.9 · Last seen 5 min. ago"; the current session says so instead of a time.
    public static func detail(_ s: SessionInfo, now: Date = Date()) -> String {
        var parts: [String] = []
        if s.deviceName?.isEmpty == false { parts.append(s.client) }
        if let place = place(s) { parts.append(place) }
        if s.current {
            parts.append("This device")
        } else if let seen = s.lastUsedAt.flatMap(parse) {
            parts.append("Last seen " + ago(seen, now: now))
        }
        return parts.joined(separator: " · ")
    }

    /// Where it was last used: country and address when a proxy reports the country.
    public static func place(_ s: SessionInfo) -> String? {
        switch (s.country, s.ip) {
        case let (c?, ip?): "\(c) · \(ip)"
        case let (c?, nil): c
        case let (nil, ip?): ip
        default: nil
        }
    }

    public static func methodName(_ m: String) -> String {
        switch m {
        case "email": "Email code or link"
        case "invite": "Invite"
        case "join": "Joined by link or domain"
        case "passkey": "Passkey"
        case "google": "Google"
        case "saml": "Single sign-on"
        default: "Other"
        }
    }

    /// The details shown for a session: sign-in method, address, first sign-in and idle expiry.
    public static func facts(_ s: SessionInfo) -> [(String, String)] {
        var out: [(String, String)] = [("Signed in with", methodName(s.method))]
        if let ip = s.ip { out.append(("IP address", ip)) }
        out.append(("Signed in", day(s.createdAt)))
        if let e = s.expiresAt { out.append(("Expires if unused", day(e))) }
        if let ua = s.userAgent { out.append(("Client", ua)) }
        return out
    }

    /// Sessions sorted as the page lists them: this device first, then most recently used.
    public static func sorted(_ list: [SessionInfo]) -> [SessionInfo] {
        list.sorted { a, b in
            if a.current != b.current { return a.current }
            return (a.lastUsedAt ?? a.createdAt) > (b.lastUsedAt ?? b.createdAt)
        }
    }

    /// Split pasted text into entries: commas, spaces and new lines separate.
    public static func ranges(in text: String) -> [String] {
        text.split(whereSeparator: { ", \n\t;".contains($0) }).map(String.init).filter { !$0.isEmpty }
    }

    /// Whether an entry is an IPv4/IPv6 address or CIDR range the server accepts.
    public static func isRange(_ s: String) -> Bool {
        let parts = s.split(separator: "/", omittingEmptySubsequences: false)
        guard parts.count <= 2, let addr = parts.first.map(String.init) else { return false }
        let max: Int
        if isIPv4(addr) { max = 32 } else if isIPv6(addr) { max = 128 } else { return false }
        if parts.count == 2 {
            guard let p = Int(parts[1]), p >= 0, p <= max, !parts[1].isEmpty, parts[1].allSatisfy(\.isNumber) else { return false }
        }
        return true
    }

    static func isIPv4(_ s: String) -> Bool {
        let o = s.split(separator: ".", omittingEmptySubsequences: false)
        return o.count == 4 && o.allSatisfy { !$0.isEmpty && $0.count <= 3 && $0.allSatisfy(\.isNumber) && Int($0)! <= 255 }
    }

    static func isIPv6(_ s: String) -> Bool {
        guard s.contains(":"), s.allSatisfy({ $0.isHexDigit || $0 == ":" || $0 == "." }) else { return false }
        var addr = in6_addr()
        return inet_pton(AF_INET6, s, &addr) == 1
    }

    static func parse(_ s: String) -> Date? { ISO8601DateFormatter.flexibleDate(s) }

    static func ago(_ d: Date, now: Date) -> String {
        let secs = now.timeIntervalSince(d)
        if secs < 60 { return "just now" }
        let f = RelativeDateTimeFormatter()
        f.unitsStyle = .short
        return f.localizedString(for: d, relativeTo: now)
    }

    static func day(_ s: String) -> String {
        guard let d = parse(s) else { return s }
        let f = DateFormatter()
        f.dateStyle = .medium
        f.timeStyle = .short
        return f.string(from: d)
    }
}

extension ISO8601DateFormatter {
    /// `2027-01-15T08:00:00.000Z` with or without fractional seconds.
    static func flexibleDate(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: s) { return d }
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: s)
    }
}

/// The server calls behind Settings › Security & access and the connect screen's other methods.
public enum SecurityAPI {
    private static func get<T: Decodable>(_ c: ServerConfig, _ path: String, _ type: T.Type, session: URLSession) async throws -> T {
        try JSONDecoder().decode(T.self, from: try await Membership.send(c.url, path, method: "GET", body: nil, token: c.token, session: session))
    }

    private static func post(_ c: ServerConfig, _ path: String, _ body: [String: Any] = [:], method: String = "POST", session: URLSession) async throws -> Data {
        try await Membership.send(c.url, path, method: method, body: try JSONSerialization.data(withJSONObject: body), token: c.token, session: session)
    }

    public static func sessions(_ c: ServerConfig, session: URLSession = .shared) async throws -> [SessionInfo] {
        struct R: Decodable { var sessions: [SessionInfo] }
        return try await get(c, "/api/sessions", R.self, session: session).sessions
    }

    /// Tell the server this device now holds the current session (its name and client), for a
    /// session the browser started and handed over with a `tangent://connect` link.
    public static func claimSession(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await post(c, "/api/sessions/current", method: "PATCH", session: session)
    }

    public static func revoke(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/sessions/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// "Revoke all": every session but this one. Returns how many ended.
    public static func revokeOthers(_ c: ServerConfig, session: URLSession = .shared) async throws -> Int {
        struct R: Decodable { var revoked: Int }
        return try JSONDecoder().decode(R.self, from: try await post(c, "/api/sessions/revoke-others", session: session)).revoked
    }

    /// Log out everywhere: every session of this account ends, this one included (SEC-07).
    public static func signOutEverywhere(_ c: ServerConfig, session: URLSession = .shared) async throws -> Int {
        struct R: Decodable { var revoked: Int }
        return try JSONDecoder().decode(R.self, from: try await post(c, "/api/auth/sign-out", session: session)).revoked
    }

    public static func passkeys(_ c: ServerConfig, session: URLSession = .shared) async throws -> [PasskeyInfo] {
        struct R: Decodable { var passkeys: [PasskeyInfo] }
        return try await get(c, "/api/passkeys", R.self, session: session).passkeys
    }

    public static func renamePasskey(_ c: ServerConfig, id: String, name: String, session: URLSession = .shared) async throws {
        _ = try await post(c, "/api/passkeys/\(id)", ["name": name], method: "PATCH", session: session)
    }

    public static func removePasskey(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/passkeys/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// A one-time browser page that adds a passkey to this account.
    public static func passkeyPage(_ c: ServerConfig, session: URLSession = .shared) async throws -> URL {
        struct R: Decodable { var url: String }
        let r = try JSONDecoder().decode(R.self, from: try await post(c, "/api/passkeys/register/link", session: session))
        guard let u = URL(string: r.url) else { throw Membership.Failure(status: 0, message: "The server sent a bad link") }
        return u
    }

    public static func allowlist(_ c: ServerConfig, session: URLSession = .shared) async throws -> IPAllowlist {
        try await get(c, "/api/workspace/ip-allowlist", IPAllowlist.self, session: session)
    }

    public static func setAllowlist(_ c: ServerConfig, ranges: [String], session: URLSession = .shared) async throws -> IPAllowlist {
        try JSONDecoder().decode(IPAllowlist.self, from: try await post(c, "/api/workspace/ip-allowlist", ["ranges": ranges], method: "PUT", session: session))
    }

    /// The sign-in methods a server offers (no token needed).
    public static func methods(server: URL, session: URLSession = .shared) async throws -> SignInMethods {
        try JSONDecoder().decode(SignInMethods.self, from: try await Membership.send(server, "/api/auth/methods", method: "GET", body: nil, token: nil, session: session))
    }

    /// The browser page for a sign-in method (`/auth/google/start`, `/auth/passkey`).
    public static func page(server: URL, path: String) -> URL? {
        URL(string: path, relativeTo: server)?.absoluteURL
    }
}

/// How this device names itself to the server, so the sessions list can say which device is which.
public enum DeviceIdentity {
    /// "Sam's Mac mini"
    public static let name: String = {
        #if os(macOS)
        return Host.current().localizedName ?? ProcessInfo.processInfo.hostName
        #else
        return ProcessInfo.processInfo.hostName
        #endif
    }()

    /// "Tangent-macOS/1.0 (macOS 27.0)"
    public static let userAgent: String = {
        let v = ProcessInfo.processInfo.operatingSystemVersion
        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "1.0"
        #if os(macOS)
        return "Tangent-macOS/\(version) (macOS \(v.majorVersion).\(v.minorVersion))"
        #else
        return "Tangent-iOS/\(version) (iOS \(v.majorVersion).\(v.minorVersion))"
        #endif
    }()
}
