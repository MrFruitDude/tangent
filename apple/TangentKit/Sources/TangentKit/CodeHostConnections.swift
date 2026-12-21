import Foundation

// The GitLab and Origin connections (`server/src/gitlab.rs`, `server/src/origin.rs`): what
// Settings › Integrations shows, the forms' validation, and the calls they make. Both share the
// code-host linking engine and the teams' pull request rules with GitHub.

/// Linkback switches, the same for GitLab and Origin.
public struct CodeHostLinkbacks: Decodable, Equatable, Sendable {
    public var linkbacks: Bool
    public var linkbacksPrivate: Bool

    public init(linkbacks: Bool = true, linkbacksPrivate: Bool = false) { self.linkbacks = linkbacks; self.linkbacksPrivate = linkbacksPrivate }

    enum CodingKeys: String, CodingKey { case linkbacks, linkbacksPrivate = "linkbacks_private" }
}

/// `GET /api/gitlab`.
public struct GitLabState: Decodable, Equatable, Sendable {
    public struct Connection: Decodable, Equatable, Sendable {
        public var id: String
        public var baseUrl: String
        public var domain: String
        public var username: String
        public var version: String
        public var scopes: [String]
        public var canWrite: Bool
        public var webhookUrl: String
        /// Admins only: what to paste as the webhook's secret token.
        public var webhookSecret: String?
        public var status: String?
        public var lastError: String?

        /// gitlab.com, or the self-hosted instance's host name.
        public var title: String { domain.lowercased() == "gitlab.com" ? "GitLab.com" : "Self-hosted · \(domain)" }

        /// The connection row's second line.
        public var detail: String {
            if status == "error" { return "Failing: \(lastError ?? "error")" }
            let access = canWrite ? "Linkbacks post as @\(username)" : "Read-only token (read_api): no linkbacks"
            return "GitLab \(version) · \(access)"
        }

        enum CodingKeys: String, CodingKey {
            case id, baseUrl = "base_url", domain, username, version, scopes, canWrite = "can_write", webhookUrl = "webhook_url"
            case webhookSecret = "webhook_secret", status, lastError = "last_error"
        }
    }

    /// GitLab's issue tracker integration that links keys to Tangent: YouTrack's, which keeps the
    /// whole key (`TNG-12`) where GitLab's custom issue tracker keeps only the number.
    public struct Autolinks: Decodable, Equatable, Sendable {
        public var integration: String
        public var projectUrl: String
        public var issuesUrl: String
        enum CodingKeys: String, CodingKey { case integration, projectUrl = "project_url", issuesUrl = "issues_url" }
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            integration = try c.decodeIfPresent(String.self, forKey: .integration) ?? "youtrack"
            projectUrl = try c.decode(String.self, forKey: .projectUrl)
            issuesUrl = try c.decode(String.self, forKey: .issuesUrl)
        }
    }

    public var connection: Connection?
    public var webhookUrl: String
    public var triggers: [String]
    public var minVersion: String
    public var settings: CodeHostLinkbacks
    public var autolinks: Autolinks
    public var editable: Bool

    enum CodingKeys: String, CodingKey { case connection, webhookUrl = "webhook_url", triggers, minVersion = "min_version", settings, autolinks, editable }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> GitLabState {
        try JSONDecoder().decode(GitLabState.self, from: try await Membership.send(c.url, "/api/gitlab", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func connect(_ c: ServerConfig, _ draft: GitLabDraft, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/gitlab/connection", method: "PUT", body: try JSONSerialization.data(withJSONObject: draft.body), token: c.token, session: session)
    }

    public static func disconnect(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/gitlab/connection", method: "DELETE", body: nil, token: c.token, session: session)
    }

    public static func saveSettings(_ c: ServerConfig, _ changes: [String: Bool], session: URLSession = .shared) async throws -> CodeHostLinkbacks {
        try JSONDecoder().decode(CodeHostLinkbacks.self, from: try await Membership.send(c.url, "/api/gitlab/settings", method: "PUT", body: try JSONSerialization.data(withJSONObject: changes), token: c.token, session: session))
    }

    /// Point a project's custom issue tracker at Tangent.
    public static func setUpAutolinks(_ c: ServerConfig, project: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/gitlab/autolinks", method: "POST", body: try JSONSerialization.data(withJSONObject: ["project": project]), token: c.token, session: session)
    }
}

/// The "Connect GitLab" form.
public struct GitLabDraft: Equatable, Sendable {
    public var selfHosted = false
    public var baseUrl = ""
    public var token = ""
    public var webhookSecret = ""

    public init(selfHosted: Bool = false, baseUrl: String = "", token: String = "", webhookSecret: String = "") {
        self.selfHosted = selfHosted; self.baseUrl = baseUrl; self.token = token; self.webhookSecret = webhookSecret
    }

    /// The instance address as the server takes it: https:// added, no trailing slash.
    public var normalizedBase: String {
        guard selfHosted else { return "https://gitlab.com" }
        var s = baseUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        while s.hasSuffix("/") { s.removeLast() }
        if !s.isEmpty && !s.contains("://") { s = "https://" + s }
        return s
    }

    /// What's wrong with the form, if anything. `updating`: a token left empty keeps the stored one.
    public func problem(updating: Bool) -> String? {
        if selfHosted {
            guard let url = URL(string: normalizedBase), let host = url.host, !host.isEmpty, ["https", "http"].contains(url.scheme ?? "") else { return "Enter your GitLab's address, like https://gitlab.example.com." }
            if !(url.path.isEmpty || url.path == "/") || url.query != nil { return "Enter the address without a path, like https://gitlab.example.com." }
        }
        if token.trimmingCharacters(in: .whitespaces).isEmpty && !updating { return "Paste a personal or project access token." }
        return nil
    }

    public var body: [String: Any] {
        var b: [String: Any] = ["base_url": normalizedBase]
        let t = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if !t.isEmpty { b["token"] = t }
        let s = webhookSecret.trimmingCharacters(in: .whitespacesAndNewlines)
        if !s.isEmpty { b["webhook_secret"] = s }
        return b
    }
}

/// `GET /api/origin`.
public struct OriginState: Decodable, Equatable, Sendable {
    public struct Connection: Decodable, Equatable, Sendable {
        public var id: String
        public var appId: String
        public var apiUrl: String
        public var webhookUrl: String
        public var status: String?
        public var lastError: String?

        public var detail: String {
            if status == "error" { return "Failing: \(lastError ?? "error")" }
            return "App \(appId) · Pull requests link to issues, with linkbacks and status rules"
        }

        enum CodingKeys: String, CodingKey { case id, appId = "app_id", apiUrl = "api_url", webhookUrl = "webhook_url", status, lastError = "last_error" }
    }

    public var connection: Connection?
    public var webhookUrl: String
    public var events: [String]
    public var settings: CodeHostLinkbacks
    public var editable: Bool

    enum CodingKeys: String, CodingKey { case connection, webhookUrl = "webhook_url", events, settings, editable }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> OriginState {
        try JSONDecoder().decode(OriginState.self, from: try await Membership.send(c.url, "/api/origin", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func enable(_ c: ServerConfig, _ draft: OriginDraft, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/origin/connection", method: "PUT", body: try JSONSerialization.data(withJSONObject: draft.body), token: c.token, session: session)
    }

    public static func disable(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/origin/connection", method: "DELETE", body: nil, token: c.token, session: session)
    }

    public static func saveSettings(_ c: ServerConfig, _ changes: [String: Bool], session: URLSession = .shared) async throws -> CodeHostLinkbacks {
        try JSONDecoder().decode(CodeHostLinkbacks.self, from: try await Membership.send(c.url, "/api/origin/settings", method: "PUT", body: try JSONSerialization.data(withJSONObject: changes), token: c.token, session: session))
    }
}

/// The "Enable Origin" form.
public struct OriginDraft: Equatable, Sendable {
    public var appId = ""
    public var privateKey = ""
    public var apiUrl = ""

    public init(appId: String = "", privateKey: String = "", apiUrl: String = "") { self.appId = appId; self.privateKey = privateKey; self.apiUrl = apiUrl }

    public func problem(updating: Bool) -> String? {
        let id = appId.trimmingCharacters(in: .whitespaces)
        if id.isEmpty { return "Enter the Origin app's ID." }
        if !id.allSatisfy({ $0.isLetter || $0.isNumber || $0 == "_" || $0 == "-" }) { return "The app ID looks like app_01…" }
        let key = privateKey.trimmingCharacters(in: .whitespacesAndNewlines)
        if key.isEmpty && !updating { return "Paste the app's private signing key." }
        if !key.isEmpty && !key.contains("BEGIN PRIVATE KEY") { return "The key is an Ed25519 private key in PEM (BEGIN PRIVATE KEY)." }
        return nil
    }

    public var body: [String: Any] {
        var b: [String: Any] = ["app_id": appId.trimmingCharacters(in: .whitespaces)]
        let key = privateKey.trimmingCharacters(in: .whitespacesAndNewlines)
        if !key.isEmpty { b["private_key"] = key }
        let api = apiUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        if !api.isEmpty { b["api_url"] = api }
        return b
    }
}

extension Attachment {
    /// The code host a pull request came from: github, gitlab or origin.
    public var codeHost: String { metadata["provider"]?.string ?? "github" }

    /// "Open on GitHub", "Open on GitLab", "Open on Origin".
    public var codeHostName: String {
        switch codeHost {
        case "gitlab": "GitLab"
        case "origin": "Origin"
        default: "GitHub"
        }
    }

    /// The pull request's number as its host writes it: GitLab's merge requests are `!7`,
    /// GitHub's and Origin's pull requests `#7`.
    public var prReference: String? { prNumber.map { CodeHostReference.number($0, host: codeHost) } }
}

public enum CodeHostReference {
    /// `!7` on GitLab, `#7` elsewhere.
    public static func number(_ n: Int, host: String) -> String { (host == "gitlab" ? "!" : "#") + String(n) }

    /// A host from a pull request address: GitLab's merge requests live under `/-/merge_requests/`.
    public static func host(ofURL url: String) -> String { url.contains("/merge_requests/") ? "gitlab" : "github" }

    /// A stored "repo #7" line in GitLab's own form ("repo !7"); other hosts' lines unchanged.
    public static func line(_ line: String, host: String, number: Int?) -> String {
        guard host == "gitlab", let n = number, line.hasSuffix(" #\(n)") else { return line }
        return String(line.dropLast("#\(n)".count)) + "!\(n)"
    }
}
