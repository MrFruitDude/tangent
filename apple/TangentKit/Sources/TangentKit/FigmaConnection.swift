import Foundation

/// Settings › Integrations › Figma (`server/src/figma.rs`): the workspace's Figma connection,
/// which previews of Figma links are taken with.
public struct FigmaState: Decodable, Equatable, Sendable {
    public struct Connection: Decodable, Equatable, Sendable {
        public var account: String?
        public var email: String?
        public var kind: String
        public var status: String?
        public var lastError: String?
        public var connectedBy: String?

        /// "Ada Figma (ada@figma.example)".
        public var title: String {
            let name = account ?? "Figma account"
            return email.map { "\(name) (\($0))" } ?? name
        }

        /// How it was connected, and by whom.
        public var detail: String {
            let how = kind == "oauth" ? "Signed in with Figma" : "Personal access token"
            let by = connectedBy.map { " · connected by \($0)" } ?? ""
            let problem = status == "error" ? (lastError.map { " · \($0)" } ?? " · needs attention") : ""
            return how + by + problem
        }

        enum CodingKeys: String, CodingKey { case account, email, kind, status, lastError = "last_error", connectedBy = "connected_by" }
    }

    public var oauthAvailable: Bool
    public var connection: Connection?
    public var editable: Bool

    enum CodingKeys: String, CodingKey { case oauthAvailable = "oauth_available", connection, editable }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> FigmaState {
        try JSONDecoder().decode(FigmaState.self, from: try await Membership.send(c.url, "/api/integrations/figma", method: "GET", body: nil, token: c.token, session: session))
    }

    /// Connect with a personal access token (the server checks it with Figma first).
    public static func connect(_ c: ServerConfig, token: String, session: URLSession = .shared) async throws -> FigmaState {
        let body = try JSONSerialization.data(withJSONObject: ["token": token.trimmingCharacters(in: .whitespacesAndNewlines)])
        return try JSONDecoder().decode(FigmaState.self, from: try await Membership.send(c.url, "/api/integrations/figma/token", method: "PUT", body: body, token: c.token, session: session))
    }

    /// Figma's sign-in page, when the server has a Figma app.
    public static func signInURL(_ c: ServerConfig, session: URLSession = .shared) async throws -> URL {
        let data = try await Membership.send(c.url, "/api/integrations/figma/connect", method: "POST", body: nil, token: c.token, session: session)
        guard let s = (try JSONSerialization.jsonObject(with: data) as? [String: Any])?["url"] as? String, let url = URL(string: s) else {
            throw Membership.Failure(status: 0, message: "Figma's sign-in page is missing")
        }
        return url
    }

    public static func disconnect(_ c: ServerConfig, session: URLSession = .shared) async throws -> FigmaState {
        try JSONDecoder().decode(FigmaState.self, from: try await Membership.send(c.url, "/api/integrations/figma", method: "DELETE", body: nil, token: c.token, session: session))
    }

    /// What's wrong with a pasted token before sending it, or nil.
    public static func tokenProblem(_ token: String) -> String? {
        let t = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.isEmpty { return "Paste a Figma personal access token." }
        if t.contains(" ") { return "A Figma token has no spaces." }
        return nil
    }
}
