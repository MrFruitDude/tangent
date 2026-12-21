import Foundation

/// Email sign-in and invites (see `docs/auth.md`). Sign-in needs no token; invites need an admin's.
public enum Membership {
    public struct Failure: Error, Equatable, LocalizedError {
        public var status: Int
        public var message: String
        public var errorDescription: String? { message }
    }

    /// What the server answers to a finished sign-in.
    public struct SignedIn: Decodable, Sendable {
        public var token: String
        public var server: String?
    }

    /// Asks the server to email a 6-digit code and a link. The answer is the same whether or not
    /// the address has an account.
    public static func startEmailSignIn(server: URL, email: String, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var message: String }
        let data = try await post(server, "/api/auth/email/start", ["email": email], token: nil, session: session)
        return (try? JSONDecoder().decode(R.self, from: data))?.message ?? "Check your email for a sign-in code."
    }

    /// Trades the emailed code for an API token.
    public static func verifyEmailCode(server: URL, email: String, code: String, session: URLSession = .shared) async throws -> SignedIn {
        let data = try await post(server, "/api/auth/email/verify", ["email": email, "code": code], token: nil, session: session)
        return try JSONDecoder().decode(SignedIn.self, from: data)
    }

    public struct InviteResult: Decodable, Sendable {
        public struct Invite: Decodable, Sendable, Identifiable {
            public var id: String
            public var email: String
            public var role: String
            public var link: String?
            public var emailSent: Bool?
            enum CodingKeys: String, CodingKey { case id, email, role, link, emailSent = "email_sent" }
        }
        public struct Skipped: Decodable, Sendable, Hashable {
            public var email: String
            public var reason: String
        }
        public var invites: [Invite]
        public var skipped: [Skipped]
        public var email: String?
    }

    /// Splits pasted text into addresses: commas, semicolons, spaces and new lines all separate.
    public static func addresses(in text: String) -> [String] {
        text.split(whereSeparator: { ",; \n\t".contains($0) }).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }

    public static func invite(_ config: ServerConfig, emails: [String], role: String, teamIds: [String],
                              session: URLSession = .shared) async throws -> InviteResult {
        let body: [String: Any] = ["emails": emails, "role": role, "team_ids": teamIds]
        let data = try await post(config.url, "/api/invites", body, token: config.token, session: session)
        return try JSONDecoder().decode(InviteResult.self, from: data)
    }

    public struct PendingInvite: Decodable, Sendable, Identifiable {
        public var id: String
        public var email: String
        public var role: String
        public var expiresAt: String?
        enum CodingKeys: String, CodingKey { case id, email, role, expiresAt = "expires_at" }
        public init(id: String, email: String, role: String, expiresAt: String? = nil) {
            self.id = id; self.email = email; self.role = role; self.expiresAt = expiresAt
        }
    }

    public static func pendingInvites(_ config: ServerConfig, session: URLSession = .shared) async throws -> [PendingInvite] {
        struct R: Decodable { var invites: [PendingInvite] }
        let data = try await send(config.url, "/api/invites", method: "GET", body: nil, token: config.token, session: session)
        return try JSONDecoder().decode(R.self, from: data).invites
    }

    public static func revokeInvite(_ config: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await send(config.url, "/api/invites/\(id)", method: "DELETE", body: nil, token: config.token, session: session)
    }

    private static func post(_ server: URL, _ path: String, _ body: [String: Any], token: String?, session: URLSession) async throws -> Data {
        try await send(server, path, method: "POST", body: try JSONSerialization.data(withJSONObject: body), token: token, session: session)
    }

    static func send(_ server: URL, _ path: String, method: String, body: Data?, token: String?, session: URLSession) async throws -> Data {
        guard let url = URL(string: path, relativeTo: server) else { throw Failure(status: 0, message: "Bad server address") }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let token { req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        // Which device a new session belongs to (Settings › Security & access, SEC-08).
        req.setValue(DeviceIdentity.userAgent, forHTTPHeaderField: "User-Agent")
        req.setValue(DeviceIdentity.name, forHTTPHeaderField: "X-Tangent-Device")
        req.httpBody = body
        req.timeoutInterval = 30
        let (data, response) = try await session.data(for: req)
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else {
            struct E: Decodable { struct Inner: Decodable { var message: String }; var error: Inner }
            let message = (try? JSONDecoder().decode(E.self, from: data))?.error.message
            throw Failure(status: code, message: message ?? (code == 429 ? "Too many requests. Try again in an hour." : "Server returned \(code)"))
        }
        return data
    }
}
