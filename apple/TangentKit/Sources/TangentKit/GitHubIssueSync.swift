import Foundation

/// GitHub Issues sync (GIT-35 to GIT-38): `GET /api/github/issue-sync` (repository to team
/// mappings and the repositories the app can sync) and the banner on a synced issue,
/// `GET /api/github/issue-sync/issues/{id}`.
public struct GitHubIssueMapping: Equatable, Sendable, Identifiable {
    public var id: String
    public var host: String
    public var repo: String
    public var teamId: String
    public var teamKey: String?
    public var teamName: String?
    /// `one_way` or `two_way`.
    public var direction: String
    public var synced: Int
    public var errors: Int

    public init(id: String, host: String = "github.com", repo: String, teamId: String, teamKey: String? = nil, teamName: String? = nil, direction: String, synced: Int = 0, errors: Int = 0) {
        self.id = id; self.host = host; self.repo = repo; self.teamId = teamId; self.teamKey = teamKey
        self.teamName = teamName; self.direction = direction; self.synced = synced; self.errors = errors
    }

    public var isTwoWay: Bool { direction == "two_way" }

    /// The line under the repository in Settings.
    public var detail: String {
        var parts = [GitHubIssueSync.directionTitle(direction) + " with " + (teamName ?? teamKey ?? "a team")]
        if host.lowercased() != "github.com" { parts.insert(host, at: 0) }
        parts.append(synced == 1 ? "1 issue synced" : "\(synced) issues synced")
        if errors > 0 { parts.append(errors == 1 ? "1 with an error" : "\(errors) with errors") }
        return parts.joined(separator: " · ")
    }
}

public struct GitHubSyncRepo: Equatable, Sendable, Hashable {
    public var host: String
    public var repo: String
    public var isPrivate: Bool
    public init(host: String = "github.com", repo: String, isPrivate: Bool = false) { self.host = host; self.repo = repo; self.isPrivate = isPrivate }
}

public struct GitHubIssueSync: Equatable, Sendable {
    public var mayManage = false
    public var mappings: [GitHubIssueMapping] = []
    public var repos: [GitHubSyncRepo] = []
    /// Whether the viewer connected their GitHub account (needed to reply in a synced thread).
    public var accountLinked = false

    public init() {}

    public static func decode(_ data: Data) throws -> GitHubIssueSync {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw GitHubIssueSyncError.message("Unexpected answer from the server") }
        var s = GitHubIssueSync()
        s.mayManage = o["may_manage"] as? Bool ?? false
        s.accountLinked = o["account_linked"] as? Bool ?? false
        s.mappings = (o["mappings"] as? [[String: Any]] ?? []).compactMap { m in
            guard let id = m["id"] as? String, let repo = m["repo"] as? String, let team = m["team_id"] as? String else { return nil }
            return GitHubIssueMapping(id: id, host: m["host"] as? String ?? "github.com", repo: repo, teamId: team, teamKey: m["team_key"] as? String, teamName: m["team_name"] as? String,
                                      direction: m["direction"] as? String ?? "one_way", synced: m["synced"] as? Int ?? 0, errors: m["errors"] as? Int ?? 0)
        }
        s.repos = (o["repos"] as? [[String: Any]] ?? []).compactMap { r in
            guard let repo = r["repo"] as? String else { return nil }
            return GitHubSyncRepo(host: r["host"] as? String ?? "github.com", repo: repo, isPrivate: r["private"] as? Bool ?? false)
        }
        return s
    }

    /// Repositories not mapped yet (a repository syncs with one team).
    public var unmappedRepos: [GitHubSyncRepo] {
        repos.filter { r in !mappings.contains { $0.repo.caseInsensitiveCompare(r.repo) == .orderedSame && $0.host.caseInsensitiveCompare(r.host) == .orderedSame } }
    }

    /// The team's two-way repository, if it has one.
    public func twoWay(team: String) -> GitHubIssueMapping? { mappings.first { $0.teamId == team && $0.isTwoWay } }

    /// Whether `direction` may be chosen for `team` (one two-way repository per team);
    /// `except` is the mapping being edited.
    public func allows(_ direction: String, team: String, except: String? = nil) -> Bool {
        direction != "two_way" || twoWay(team: team).map { $0.id == except } ?? true
    }

    public static func directionTitle(_ d: String) -> String { d == "two_way" ? "Two-way" : "One-way" }

    public static func directionHelp(_ d: String) -> String {
        d == "two_way" ? "Issues created on either side get a synced copy on the other." : "Issues opened on GitHub get a synced copy in the team."
    }
}

/// What the banner on a synced issue shows (GIT-38).
public struct GitHubIssueSyncStatus: Equatable, Sendable {
    public var linked = false
    public var repo: String?
    public var number: Int?
    public var url: String?
    /// `synced`, `error`, `creating` or `gone`.
    public var state: String?
    public var error: String?
    public var direction: String?
    public var accountLinked = false

    public init() {}

    public static func decode(_ data: Data) throws -> GitHubIssueSyncStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw GitHubIssueSyncError.message("Unexpected answer from the server") }
        var s = GitHubIssueSyncStatus()
        s.linked = o["linked"] as? Bool ?? false
        s.repo = o["repo"] as? String
        s.number = o["number"] as? Int
        s.url = o["url"] as? String
        s.state = o["state"] as? String
        s.error = o["error"] as? String
        s.direction = o["direction"] as? String
        s.accountLinked = o["account_linked"] as? Bool ?? false
        return s
    }

    public var isError: Bool { state == "error" || state == "gone" }

    /// `owner/name#41`, or the repository alone while the issue is being created.
    public var reference: String {
        guard let repo else { return "GitHub" }
        return number.map { "\(repo)#\($0)" } ?? repo
    }

    /// The banner's main line.
    public var title: String {
        guard linked else { return "" }
        switch state {
        case "error": return "GitHub sync stopped for \(reference)"
        case "gone": return "\(reference) was deleted on GitHub"
        case "creating": return "Creating this issue in \(reference)…"
        default: return "Synced with \(reference) on GitHub"
        }
    }

    /// The line under it: the error, or what syncing means for the viewer.
    public var detail: String? {
        if isError { return error ?? "GitHub refused the last change." }
        if !accountLinked { return "Connect your GitHub account in Settings › Preferences to reply in the synced thread; other comments stay in Tangent." }
        return "Replies in the synced thread post to GitHub; other comments stay in Tangent. Remove the GitHub link to stop syncing."
    }
}

public enum GitHubIssueSyncError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func issueSyncSend(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> Data {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw GitHubIssueSyncError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw GitHubIssueSyncError.message(message ?? Membership.Failure.bare(status).message)
        }
        return answer
    }

    public func gitHubIssueSync() async throws -> GitHubIssueSync { try GitHubIssueSync.decode(try await issueSyncSend("/api/github/issue-sync")) }

    public func gitHubIssueSyncAdd(host: String, repo: String, team: String, direction: String) async throws -> GitHubIssueSync {
        try GitHubIssueSync.decode(try await issueSyncSend("/api/github/issue-sync/mappings", method: "POST", body: ["host": host, "repo": repo, "team_id": team, "direction": direction]))
    }

    /// Edit a link: move it to another repository and/or change its direction.
    public func gitHubIssueSyncChange(_ id: String, repo: String? = nil, direction: String? = nil) async throws -> GitHubIssueSync {
        var body: [String: Any] = [:]
        if let repo { body["repo"] = repo }
        if let direction { body["direction"] = direction }
        return try GitHubIssueSync.decode(try await issueSyncSend("/api/github/issue-sync/mappings/\(id)", method: "PUT", body: body))
    }

    public func gitHubIssueSyncRemove(_ id: String) async throws -> GitHubIssueSync {
        try GitHubIssueSync.decode(try await issueSyncSend("/api/github/issue-sync/mappings/\(id)", method: "DELETE"))
    }

    public func gitHubIssueSyncStatus(issue: String) async throws -> GitHubIssueSyncStatus {
        try GitHubIssueSyncStatus.decode(try await issueSyncSend("/api/github/issue-sync/issues/\(issue)"))
    }
}
