import Foundation

/// Jira sync (INT-28 to INT-40) as the apps show it: Settings › Integrations › Jira reads
/// `GET /api/jira` (sites, space-to-team mappings, your linked Atlassian account) and the banner
/// on a synced issue or project reads `GET /api/jira/items/{issues|projects}/{id}`
/// (server/src/jira_sync/mod.rs).
public struct JiraSite: Equatable, Sendable, Identifiable {
    public struct Space: Equatable, Sendable, Identifiable {
        public let key: String
        public let name: String
        public var id: String { key }
    }

    public let id: String
    public var host: String
    /// `cloud` or `server`.
    public var kind: String
    public var serviceAccount = false
    public var manualWebhook = false
    /// `installed`, `manual`, `awaiting_secret` or `missing` (admins only).
    public var webhook: String?
    public var webhookURL: String?
    public var jql: String?
    /// The Jira account that configured the site ("Enabled by").
    public var enabledBy: String?
    /// The connection's health: `active`, `error` or `disconnected`.
    public var status: String?
    public var lastError: String?
    public var metadataAt: Date?
    public var spaces: [Space] = []
    public var priorities = 0
    public var fields = 0
    /// Your own linked Atlassian account on this site.
    public var myAccount: String?
    public var myAccountId: String?

    public var awaitingSecret: Bool { webhook == "awaiting_secret" }
    public var kindLabel: String { kind == "server" ? "Jira Server" : "Jira Cloud" }

    /// The line under the host.
    public var summary: String {
        if status == "error", let lastError { return "Needs attention: \(lastError)" }
        if awaitingSecret { return "Waiting for the webhook secret from your Jira admin" }
        var parts = [kindLabel]
        if serviceAccount { parts.append("service account") }
        if let enabledBy { parts.append("enabled by \(enabledBy)") }
        parts.append(spaces.count == 1 ? "1 space" : "\(spaces.count) spaces")
        return parts.joined(separator: " · ")
    }

    /// "Metadata read 5 min ago": when spaces and fields were last read.
    public func metadataLine(now: Date = Date()) -> String {
        guard let metadataAt else { return "Spaces and fields not read yet" }
        return "\(priorities) priorities and \(fields) fields, read \(RelativeDates.string(for: metadataAt, now: now))"
    }
}

public struct JiraMapping: Equatable, Sendable, Identifiable {
    public let id: String
    public var siteId: String
    public var host: String
    public var spaceKey: String
    public var spaceName: String?
    public var teamId: String
    public var teamKey: String?
    public var teamName: String?
    /// `jira` (Jira creates; edits flow both ways) or `both`.
    public var direction: String
    public var syncIssues = true
    public var synced = 0
    public var errors = 0

    public var twoWay: Bool { direction == "both" }

    public var detail: String {
        var s = JiraRules.directionLabel(direction)
        s += synced == 1 ? " · 1 synced issue" : " · \(synced) synced issues"
        if errors > 0 { s += errors == 1 ? " · 1 in error" : " · \(errors) in error" }
        return s
    }
}

public struct JiraOverview: Equatable, Sendable {
    public var mayManage = false
    public var sites: [JiraSite] = []
    public var mappings: [JiraMapping] = []
    /// The webhook address to give a Jira admin, right after connecting with a manual webhook.
    public var pendingWebhookURL: String?
    /// Labels that are Jira components (INT-34): they can't be grouped, renamed, moved or deleted.
    public var componentLabelIds: Set<String> = []

    public init() {}

    public static func decode(_ data: Data) throws -> JiraOverview {
        guard var o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw JiraError.message("Unexpected answer from the server") }
        var out = JiraOverview()
        if let inner = o["overview"] as? [String: Any] {
            out.pendingWebhookURL = o["webhook_url"] as? String
            o = inner
        }
        out.mayManage = o["may_manage"] as? Bool ?? false
        out.componentLabelIds = Set(o["component_labels"] as? [String] ?? [])
        out.sites = (o["sites"] as? [[String: Any]] ?? []).compactMap { s in
            guard let id = s["id"] as? String, let host = s["host"] as? String else { return nil }
            var site = JiraSite(id: id, host: host, kind: s["kind"] as? String ?? "cloud")
            site.serviceAccount = s["service_account"] as? Bool ?? false
            site.manualWebhook = s["manual_webhook"] as? Bool ?? false
            site.webhook = s["webhook"] as? String
            site.webhookURL = s["webhook_url"] as? String
            site.jql = s["jql"] as? String
            site.enabledBy = s["enabled_by"] as? String
            site.status = s["status"] as? String
            site.lastError = s["last_error"] as? String
            site.metadataAt = Dates.parse(s["metadata_at"] as? String)
            site.spaces = (s["spaces"] as? [[String: Any]] ?? []).compactMap { sp in
                guard let key = sp["key"] as? String else { return nil }
                return JiraSite.Space(key: key, name: sp["name"] as? String ?? key)
            }
            site.priorities = s["priorities"] as? Int ?? 0
            site.fields = s["fields"] as? Int ?? 0
            if let mine = s["my_account"] as? [String: Any] {
                site.myAccountId = mine["account_id"] as? String
                site.myAccount = mine["display_name"] as? String ?? site.myAccountId
            }
            return site
        }
        out.mappings = (o["mappings"] as? [[String: Any]] ?? []).compactMap { m in
            guard let id = m["id"] as? String, let site = m["site_id"] as? String, let key = m["space_key"] as? String, let team = m["team_id"] as? String else { return nil }
            var map = JiraMapping(id: id, siteId: site, host: m["host"] as? String ?? "", spaceKey: key, teamId: team, direction: m["direction"] as? String ?? "jira")
            map.spaceName = m["space_name"] as? String
            map.teamKey = m["team_key"] as? String
            map.teamName = m["team_name"] as? String
            map.syncIssues = m["sync_issues"] as? Bool ?? true
            map.synced = m["synced"] as? Int ?? 0
            map.errors = m["errors"] as? Int ?? 0
            return map
        }
        return out
    }

    /// Spaces of a site that no team receives yet (each space maps to one team).
    public func unmappedSpaces(site: String) -> [JiraSite.Space] {
        let taken = Set(mappings.filter { $0.siteId == site }.map(\.spaceKey))
        return (sites.first { $0.id == site }?.spaces ?? []).filter { !taken.contains($0.key) }
    }
}

/// What the banner on a synced issue or project shows (INT-37).
public struct JiraItemStatus: Equatable, Sendable {
    public var linked = false
    public var key: String?
    public var url: String?
    public var host: String?
    /// `synced` or `error`.
    public var state: String?
    public var error: String?
    public var direction: String?
    /// Whether the viewer linked their Atlassian account (their replies post to Jira as them).
    public var accountLinked = false

    public init() {}

    public static func decode(_ data: Data) throws -> JiraItemStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw JiraError.message("Unexpected answer from the server") }
        var s = JiraItemStatus()
        s.linked = o["linked"] as? Bool ?? false
        s.key = o["key"] as? String
        s.url = o["url"] as? String
        s.host = o["host"] as? String
        s.state = o["state"] as? String
        s.error = o["error"] as? String
        s.direction = o["direction"] as? String
        s.accountLinked = o["account_linked"] as? Bool ?? false
        return s
    }

    public var isError: Bool { state == "error" }

    /// The banner's main line.
    public var title: String {
        guard linked else { return "" }
        let key = key.map { "\($0)" } ?? "a Jira item"
        return isError ? "Jira sync stopped for \(key)" : "Synced with \(key) in Jira"
    }

    /// The line under it: the error, or what syncing means for the viewer.
    public var detail: String? {
        if isError { return error ?? "Jira refused the last change." }
        if !accountLinked { return "Link your Atlassian account in Settings › Advanced › Other services so your comments post to Jira as you." }
        return nil
    }
}

public enum JiraRules {
    /// What Settings › Labels offers for these labels: Jira component labels follow Jira's
    /// components, so they are never grouped, made into a group, merged, moved or deleted here.
    public struct LabelActions: Equatable, Sendable {
        public var group = true
        public var delete = true
        public var rename = true
        public var move = true
        public init(group: Bool = true, delete: Bool = true, rename: Bool = true, move: Bool = true) {
            self.group = group; self.delete = delete; self.rename = rename; self.move = move
        }
    }

    public static func labelActions(_ ids: some Sequence<String>, components: Set<String>) -> LabelActions {
        let locked = ids.contains(where: components.contains)
        return LabelActions(group: !locked, delete: !locked, rename: !locked, move: !locked)
    }

    public static func mayManage(me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_integrations", me: me, permissions: permissions)
    }

    public static func directionLabel(_ d: String) -> String {
        d == "both" ? "Two-way: new issues on either side" : "One-way: new issues come from Jira"
    }

    /// The Connect form: host and token always; Cloud with a user token also needs the email.
    public static func connectReady(host: String, token: String, email: String, kind: String, serviceAccount: Bool) -> Bool {
        let t = { (s: String) in !s.trimmingCharacters(in: .whitespaces).isEmpty }
        guard t(host), t(token) else { return false }
        return kind == "server" || serviceAccount || t(email)
    }

    /// A service account can't create webhooks, so its webhook is always manual.
    public static func manualWebhook(requested: Bool, serviceAccount: Bool) -> Bool { requested || serviceAccount }
}

public enum JiraError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func jiraSend(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> Data {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw JiraError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw JiraError.message(message ?? "Server returned \(status)")
        }
        return answer
    }

    private func jiraCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> JiraOverview {
        try JiraOverview.decode(try await jiraSend(path, method: method, body: body))
    }

    public func jiraOverview() async throws -> JiraOverview { try await jiraCall("/api/jira") }

    /// Connect a site: `host`, `kind` (`cloud`/`server`), `email` or `username`, `token`,
    /// `service_account`, `manual_webhook`.
    public func jiraConnect(_ fields: [String: Any]) async throws -> JiraOverview {
        try await jiraCall("/api/jira/sites", method: "POST", body: fields)
    }

    public func jiraDisconnect(site: String) async throws -> JiraOverview { try await jiraCall("/api/jira/sites/\(site)", method: "DELETE") }

    /// Save a manual webhook's secret and/or the JQL filter (`jql` empty clears it).
    public func jiraWebhook(site: String, secret: String? = nil, jql: String? = nil) async throws -> JiraOverview {
        var body: [String: Any] = [:]
        if let secret { body["secret"] = secret }
        if let jql { body["jql"] = jql }
        return try await jiraCall("/api/jira/sites/\(site)/webhook", method: "PUT", body: body)
    }

    public func jiraRefresh(site: String) async throws -> JiraOverview { try await jiraCall("/api/jira/sites/\(site)/refresh", method: "POST") }

    public func jiraAddMapping(site: String, space: String, team: String, direction: String) async throws -> JiraOverview {
        try await jiraCall("/api/jira/mappings", method: "POST", body: ["site_id": site, "space_key": space, "team_id": team, "direction": direction, "sync_issues": true])
    }

    public func jiraChangeMapping(_ id: String, direction: String? = nil, syncIssues: Bool? = nil) async throws -> JiraOverview {
        var body: [String: Any] = [:]
        if let direction { body["direction"] = direction }
        if let syncIssues { body["sync_issues"] = syncIssues }
        return try await jiraCall("/api/jira/mappings/\(id)", method: "PUT", body: body)
    }

    public func jiraRemoveMapping(_ id: String) async throws -> JiraOverview { try await jiraCall("/api/jira/mappings/\(id)", method: "DELETE") }

    /// Link your own Atlassian account on a site (Cloud: email + API token; Server: a personal access token).
    public func jiraLinkAccount(site: String, email: String?, token: String) async throws -> JiraOverview {
        var body: [String: Any] = ["site_id": site, "token": token]
        if let email, !email.isEmpty { body["email"] = email }
        return try await jiraCall("/api/jira/accounts", method: "POST", body: body)
    }

    public func jiraUnlinkAccount(site: String) async throws -> JiraOverview { try await jiraCall("/api/jira/accounts/\(site)", method: "DELETE") }

    /// The banner state for an issue (`issues`) or project (`projects`).
    public func jiraItem(_ kind: String, id: String) async throws -> JiraItemStatus {
        try JiraItemStatus.decode(try await jiraSend("/api/jira/items/\(kind)/\(id)"))
    }
}
