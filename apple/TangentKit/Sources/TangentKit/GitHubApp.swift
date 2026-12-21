import Foundation

/// The workspace's GitHub Apps and what they reach (`GET /api/github/app`): one app per host
/// (github.com, an organization's ghe.com domain, a GitHub Enterprise Server), the
/// organizations that installed them with their repositories, the autolink rules per team
/// prefix and the GitHub settings (linkbacks, AI drafts, commit linking, code access).
public struct GitHubAppState: Decodable, Equatable, Sendable {
    public var hosts: [GitHubHost]
    public var installations: [GitHubOrg]
    public var autolinks: [GitHubAutolink]
    public var settings: GitHubSettings
    public var editable: Bool

    public init(hosts: [GitHubHost] = [], installations: [GitHubOrg] = [], autolinks: [GitHubAutolink] = [], settings: GitHubSettings = GitHubSettings(), editable: Bool = false) {
        self.hosts = hosts; self.installations = installations; self.autolinks = autolinks; self.settings = settings; self.editable = editable
    }

    /// The organizations installed on one host, in install order.
    public func organizations(on host: GitHubHost) -> [GitHubOrg] {
        installations.filter { $0.host.caseInsensitiveCompare(host.domain) == .orderedSame }
    }

    /// Whether Tangent may read `repo`'s diffs and files on `host`. Without a host: on the host of
    /// an installation that has the repository (github.com when none lists it), as the server
    /// picks it when reading code.
    public func codeAccess(_ repo: String, host: String? = nil) -> Bool {
        let hosts = host.map { [$0] } ?? hosts(of: repo)
        return hosts.contains { h in settings.codeAccess.contains { $0.matches(host: h, repo: repo) } }
    }

    /// The hosts of the installations that have `repo` (listed, or the organization installed
    /// with all repositories).
    public func hosts(of repo: String) -> [String] {
        let owner = repo.split(separator: "/").first.map(String.init) ?? ""
        let found = installations.filter { o in
            o.repositories.contains { $0.fullName.caseInsensitiveCompare(repo) == .orderedSame }
                || (o.repositorySelection == "all" && o.accountLogin.caseInsensitiveCompare(owner) == .orderedSame)
        }.map(\.host)
        var seen = Set<String>()
        let unique = found.filter { seen.insert($0.lowercased()).inserted }
        return unique.isEmpty ? ["github.com"] : unique
    }

    /// Repositories an admin can create autolinks on: every listed one outside Enterprise Server.
    public var autolinkRepositories: [String] {
        installations.filter { !$0.enterpriseServer }.flatMap { $0.repositories.map(\.fullName) }
    }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> GitHubAppState {
        try JSONDecoder().decode(GitHubAppState.self, from: try await Membership.send(c.url, "/api/github/app", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func refreshInstallations(_ c: ServerConfig) async throws {
        _ = try await Membership.send(c.url, "/api/github/refresh", method: "POST", body: Data("{}".utf8), token: c.token, session: .shared)
    }

    public static func saveHost(_ c: ServerConfig, _ draft: GitHubHostDraft, session: URLSession = .shared) async throws -> GitHubHost {
        let data = try JSONSerialization.data(withJSONObject: draft.body)
        return try JSONDecoder().decode(GitHubHost.self, from: try await Membership.send(c.url, "/api/github/hosts", method: "PUT", body: data, token: c.token, session: session))
    }

    public static func removeHost(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/github/hosts/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// Change some settings: `linkbacks`, `linkbacks_private`, `ai_drafts` (Bool) or
    /// `commit_installation` (Int, or NSNull for the default).
    public static func settingsBody(_ changes: [String: Any]) throws -> Data {
        try JSONSerialization.data(withJSONObject: changes)
    }

    public static func saveSettings(_ c: ServerConfig, body data: Data, session: URLSession = .shared) async throws -> GitHubSettings {
        return try JSONDecoder().decode(GitHubSettings.self, from: try await Membership.send(c.url, "/api/github/settings", method: "PUT", body: data, token: c.token, session: session))
    }

    /// The `PUT /api/github/code-access` body: `host` names which GitHub the repository is on
    /// (left out: the server takes the installation that has it).
    public static func codeAccessBody(repo: String, enabled: Bool, host: String?) throws -> Data {
        var b: [String: Any] = ["repo": repo, "enabled": enabled]
        if let host, !host.isEmpty { b["host"] = host }
        return try JSONSerialization.data(withJSONObject: b, options: .sortedKeys)
    }

    public static func setCodeAccess(_ c: ServerConfig, repo: String, host: String?, enabled: Bool, session: URLSession = .shared) async throws -> GitHubSettings {
        let data = try codeAccessBody(repo: repo, enabled: enabled, host: host)
        return try JSONDecoder().decode(GitHubSettings.self, from: try await Membership.send(c.url, "/api/github/code-access", method: "PUT", body: data, token: c.token, session: session))
    }

    /// Create the missing team-prefix autolinks on a repository. Returns the prefixes created
    /// and those it already had.
    public static func createAutolinks(_ c: ServerConfig, repo: String, session: URLSession = .shared) async throws -> (created: [String], existing: [String]) {
        struct R: Decodable { var created: [String]; var existing: [String] }
        let data = try JSONSerialization.data(withJSONObject: ["repo": repo])
        let r = try JSONDecoder().decode(R.self, from: try await Membership.send(c.url, "/api/github/autolinks", method: "POST", body: data, token: c.token, session: session))
        return (r.created, r.existing)
    }

    /// A pull request's diff, for a repository with code access.
    public static func diff(_ c: ServerConfig, repo: String, number: Int, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var diff: String }
        return try JSONDecoder().decode(R.self, from: try await diffAnswer(c, repo: repo, number: number, session: session)).diff
    }

    /// The pull request view's diff rows: the server's `rows` (which lines take a comment, and
    /// on which line and side), or the diff parsed here when the server doesn't send them.
    public static func diffRows(_ c: ServerConfig, repo: String, number: Int, session: URLSession = .shared) async throws -> [PRDiffRow] {
        try PRDiffRow.decode(try await diffAnswer(c, repo: repo, number: number, session: session))
    }

    static func diffAnswer(_ c: ServerConfig, repo: String, number: Int, session: URLSession) async throws -> Data {
        var q = URLComponents()
        q.queryItems = [URLQueryItem(name: "repo", value: repo), URLQueryItem(name: "number", value: String(number))]
        let path = "/api/github/code/diff?" + (q.percentEncodedQuery ?? "")
        return try await Membership.send(c.url, path, method: "GET", body: nil, token: c.token, session: session)
    }
}

/// Who sees the GitHub settings pages. Guests don't: the installed organizations' repository
/// lists (private repository names among them) and the linking settings are for members, and
/// the server answers 403 to a guest.
public enum GitHubSettingsAccess {
    public static let guestNote = "GitHub settings are visible to workspace members."

    /// Whether `me` may see the organizations, their repositories and the GitHub settings.
    public static func showsRepositories(_ me: User?) -> Bool { me.map { !$0.isGuest } ?? false }

    /// What a failed load of `/api/github/app` (or `/api/code-hosts/settings`) means: a 403 is
    /// "not yours to see" (no error shown, nothing listed); anything else is an error to show.
    public static func failureNote(_ error: Error) -> (forbidden: Bool, message: String?) {
        if let f = error as? Membership.Failure, f.status == 403 { return (true, nil) }
        return (false, (error as? Membership.Failure)?.message ?? "Couldn't load GitHub.")
    }
}

/// Where my personal settings live. The connected accounts (my GitHub account) are under
/// Account only in one place (Account › Connected accounts).
public enum PersonalSettingsLayout {
    public enum Page: String, CaseIterable, Sendable { case account, preferences }
    public enum Section: String, Sendable { case profile, email, connectedAccounts, leaveWorkspace, accountPreferences, notifications, defaultHome }

    public static func sections(_ page: Page) -> [Section] {
        switch page {
        case .account: [.profile, .email, .connectedAccounts, .leaveWorkspace]
        case .preferences: [.accountPreferences, .notifications, .defaultHome]
        }
    }

    public static func shows(_ section: Section, on page: Page) -> Bool { sections(page).contains(section) }
}

/// One registered GitHub App. Secrets never come back from the server.
public struct GitHubHost: Decodable, Equatable, Sendable, Identifiable {
    public enum Kind: String, CaseIterable, Sendable {
        case github, gheCloud = "ghe_cloud", ghes

        public var title: String {
            switch self {
            case .github: "GitHub.com"
            case .gheCloud: "GitHub Enterprise Cloud"
            case .ghes: "GitHub Enterprise Server"
            }
        }

        /// What the host does, in one line.
        public var summary: String {
            switch self {
            case .github: "Pull requests, commits, linkbacks and code access."
            case .gheCloud: "For organizations on a ghe.com domain. Set up once per organization."
            case .ghes: "Self-hosted GitHub. Pull request linking and status rules only: commits are not linked and nothing is posted back."
            }
        }
    }

    public var id: String
    public var kindRaw: String
    public var domain: String
    public var appId: String
    public var appSlug: String?
    public var apiUrl: String
    public var webUrl: String
    public var addOrgUrl: String?
    public var features: [String]
    public var oauth: Bool
    public var webhookUrl: String
    public var status: String?
    public var lastError: String?

    public var kind: Kind { Kind(rawValue: kindRaw) ?? .github }
    public var isServer: Bool { kind == .ghes }

    enum CodingKeys: String, CodingKey {
        case id, kindRaw = "kind", domain, appId = "app_id", appSlug = "app_slug", apiUrl = "api_url", webUrl = "web_url", addOrgUrl = "add_org_url"
        case features, oauth, webhookUrl = "webhook_url", status, lastError = "last_error"
    }
}

/// An organization (or account) that installed an app.
public struct GitHubOrg: Decodable, Equatable, Sendable, Identifiable {
    public struct Repo: Decodable, Equatable, Sendable, Identifiable {
        public var fullName: String
        public var isPrivate: Bool
        public var codeAccess: Bool
        public var id: String { fullName }
        enum CodingKeys: String, CodingKey { case fullName = "full_name", isPrivate = "private", codeAccess = "code_access" }
    }

    public var installationId: Int
    public var accountLogin: String
    public var accountType: String?
    public var host: String
    public var repositorySelection: String
    public var repositories: [Repo]
    public var suspended: Bool
    /// Pushes from this organization link commits (one organization does).
    public var commitLinking: Bool
    public var enterpriseServer: Bool
    public var id: Int { installationId }

    /// The second line Settings shows for it.
    public var detail: String {
        var parts: [String] = []
        if suspended { parts.append("Suspended on GitHub") }
        parts.append(repositorySelection == "all" ? "All repositories" : "\(repositories.count) selected")
        if commitLinking { parts.append("Commit linking") }
        return parts.joined(separator: " · ")
    }

    enum CodingKeys: String, CodingKey {
        case installationId = "installation_id", accountLogin = "account_login", accountType = "account_type", host
        case repositorySelection = "repository_selection", repositories, suspended, commitLinking = "commit_linking", enterpriseServer = "enterprise_server"
    }
}

public struct GitHubAutolink: Decodable, Equatable, Sendable, Identifiable {
    public var keyPrefix: String
    public var urlTemplate: String
    public var id: String { keyPrefix }
    enum CodingKeys: String, CodingKey { case keyPrefix = "key_prefix", urlTemplate = "url_template" }
}

/// One repository opened to code access, on one host: the same `owner/name` on github.com and on
/// a ghe.com domain are two settings.
public struct GitHubCodeRepo: Decodable, Equatable, Sendable, CustomStringConvertible {
    public var host: String
    public var repo: String

    public init(host: String = "github.com", repo: String) { self.host = host; self.repo = repo }

    /// `{host, repo}`; a bare `"owner/name"` (settings saved before hosts were named) is github.com.
    public init(from decoder: Decoder) throws {
        if let repo = try? decoder.singleValueContainer().decode(String.self) {
            self.init(repo: repo)
            return
        }
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(host: try c.decodeIfPresent(String.self, forKey: .host) ?? "github.com", repo: try c.decode(String.self, forKey: .repo))
    }

    public func matches(host: String, repo: String) -> Bool {
        self.host.caseInsensitiveCompare(host) == .orderedSame && self.repo.caseInsensitiveCompare(repo) == .orderedSame
    }

    /// `owner/name`, with the host in front when it isn't github.com.
    public var description: String { host.lowercased() == "github.com" ? repo : "\(host)/\(repo)" }

    enum CodingKeys: String, CodingKey { case host, repo }
}

public struct GitHubSettings: Decodable, Equatable, Sendable {
    public var linkbacks: Bool
    public var linkbacksPrivate: Bool
    public var aiDrafts: Bool
    public var commitInstallation: Int?
    public var codeAccess: [GitHubCodeRepo]

    public init(linkbacks: Bool = true, linkbacksPrivate: Bool = false, aiDrafts: Bool = false, commitInstallation: Int? = nil, codeAccess: [GitHubCodeRepo] = []) {
        self.linkbacks = linkbacks; self.linkbacksPrivate = linkbacksPrivate; self.aiDrafts = aiDrafts; self.commitInstallation = commitInstallation; self.codeAccess = codeAccess
    }

    enum CodingKeys: String, CodingKey {
        case linkbacks, linkbacksPrivate = "linkbacks_private", aiDrafts = "ai_drafts", commitInstallation = "commit_installation", codeAccess = "code_access"
    }
}

/// The "Add a GitHub App" form: what an admin types, checked before it is sent.
public struct GitHubHostDraft: Equatable, Sendable {
    public var kind: GitHubHost.Kind
    public var domain: String
    public var appId: String
    public var appSlug: String
    public var privateKey: String
    public var webhookSecret: String
    public var clientId: String
    public var clientSecret: String
    /// The REST API's address when it is not the host's usual one (a proxy in front of an
    /// Enterprise Server). Empty: the default.
    public var apiUrl: String

    public init(kind: GitHubHost.Kind = .github, domain: String = "", appId: String = "", appSlug: String = "", privateKey: String = "", webhookSecret: String = "", clientId: String = "", clientSecret: String = "", apiUrl: String = "") {
        self.kind = kind; self.domain = domain; self.appId = appId; self.appSlug = appSlug; self.privateKey = privateKey
        self.webhookSecret = webhookSecret; self.clientId = clientId; self.clientSecret = clientSecret; self.apiUrl = apiUrl
    }

    private func t(_ s: String) -> String { s.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// The domain as the server stores it.
    public var normalizedDomain: String {
        switch kind {
        case .github: return "github.com"
        default:
            var d = t(domain).lowercased()
            for p in ["https://", "http://"] where d.hasPrefix(p) { d.removeFirst(p.count) }
            while d.hasSuffix("/") { d.removeLast() }
            return d
        }
    }

    /// What is wrong, or nil when it can be sent. `updating`: secrets may stay empty.
    public func problem(updating: Bool = false) -> String? {
        let d = normalizedDomain
        if kind == .gheCloud && !(d.hasSuffix(".ghe.com") && d.split(separator: ".").count == 3) { return "Enter your organization's domain, like acme.ghe.com." }
        if kind == .ghes && (d.isEmpty || !d.contains(".") || d == "github.com" || d.hasSuffix(".ghe.com")) { return "Enter your GitHub Enterprise Server's host name." }
        if t(appId).isEmpty || !t(appId).allSatisfy(\.isNumber) { return "The app ID is the number on the app's settings page." }
        if !updating && !t(privateKey).contains("PRIVATE KEY") { return "Paste the private key (.pem) generated for the app." }
        if !updating && t(webhookSecret).isEmpty { return "Enter the webhook secret you set on the app." }
        return nil
    }

    /// The `PUT /api/github/hosts` body. Empty optional fields are left out (kept on the server).
    public var body: [String: Any] {
        var b: [String: Any] = ["kind": kind.rawValue, "app_id": t(appId)]
        if kind != .github { b["domain"] = normalizedDomain }
        for (k, v) in [("app_slug", appSlug), ("private_key", privateKey), ("webhook_secret", webhookSecret), ("client_id", clientId), ("client_secret", clientSecret), ("api_url", apiUrl)] where !t(v).isEmpty {
            b[k] = k == "private_key" ? v.trimmingCharacters(in: .whitespacesAndNewlines) + "\n" : t(v)
        }
        if kind != .github { b.removeValue(forKey: "client_id"); b.removeValue(forKey: "client_secret") }
        return b
    }
}

/// One line of a unified diff, as the diff view colours it.
public struct DiffLine: Equatable, Sendable, Identifiable {
    public enum Kind: Sendable { case file, hunk, added, removed, context }
    public var id: Int
    public var kind: Kind
    public var text: String

    /// Lines of `diff`, at most `limit`.
    public static func parse(_ diff: String, limit: Int = 2000) -> [DiffLine] {
        var out: [DiffLine] = []
        for (i, raw) in diff.split(separator: "\n", omittingEmptySubsequences: false).prefix(limit).enumerated() {
            let line = String(raw)
            let kind: Kind
            if line.hasPrefix("diff --git") { kind = .file }
            else if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("index ") { continue }
            else if line.hasPrefix("@@") { kind = .hunk }
            else if line.hasPrefix("+") { kind = .added }
            else if line.hasPrefix("-") { kind = .removed }
            else { kind = .context }
            if kind == .context && line.isEmpty && i == diff.split(separator: "\n", omittingEmptySubsequences: false).count - 1 { continue }
            out.append(DiffLine(id: i, kind: kind, text: kind == .file ? Self.fileName(line) : line))
        }
        return out
    }

    /// `diff --git a/src/x b/src/x` → `src/x`.
    static func fileName(_ header: String) -> String {
        guard let r = header.range(of: " b/", options: .backwards) else { return header }
        return String(header[r.upperBound...])
    }
}

extension Attachment {
    /// `owner/name` of a pull request or commit.
    public var prRepo: String? { metadata["repo"]?.string }
    /// Filed from a `TEAM-NEW` placeholder in the pull request.
    public var fromPlaceholder: Bool { metadata["placeholder"]?.bool ?? false }
}
