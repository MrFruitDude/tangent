import Foundation

// External MCP connectors for the agent (AI-51 to AI-56) and automations (AUTO-23 to AUTO-25):
// what `GET /api/agent/connectors` (server/src/agent/connectors.rs) serves, the rules the
// settings pages follow, and the calls they make.

/// The workspace's connector policy (Settings › Administration › MCP connectors).
public struct ConnectorPolicy: Decodable, Sendable, Hashable {
    public var enabled: Bool
    /// `all` or `directory`.
    public var mode: String
    public init(enabled: Bool = false, mode: String = "all") { self.enabled = enabled; self.mode = mode }
    public var directoryOnly: Bool { mode == "directory" }
}

public struct ConnectorTool: Decodable, Sendable, Hashable, Identifiable {
    public var name: String
    public var title: String?
    public var description: String?
    public var readOnly: Bool?
    public var id: String { name }
    public init(name: String, title: String? = nil, description: String? = nil, readOnly: Bool? = nil) {
        self.name = name; self.title = title; self.description = description; self.readOnly = readOnly
    }
    public var displayName: String { (title?.isEmpty == false ? title : nil) ?? name }
}

/// My account on a connector.
public struct ConnectorAccount: Decodable, Sendable, Hashable {
    /// `connected` or `expired`.
    public var status: String
    public var serverName: String?
    public var lastError: String?
    public var connectedAt: String?
    public var tools: [ConnectorTool]
}

public struct ConnectorTeam: Decodable, Sendable, Hashable { public var id: String; public var key: String; public var name: String }

public struct MCPConnector: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var url: String
    public var description: String
    /// `oauth`, `custom_oauth` or `headers`.
    public var auth: String
    public var clientId: String?
    public var hasClientSecret: Bool?
    /// `workspace` (the directory), `personal` or `team`.
    public var scope: String
    public var team: ConnectorTeam?
    public var ownerId: String
    public var ownerName: String?
    public var catalogKey: String?
    /// The workspace policy lets it be used now.
    public var allowed: Bool
    public var canEdit: Bool
    public var account: ConnectorAccount?

    public init(id: String, name: String, url: String, description: String = "", auth: String = "oauth", scope: String = "personal", team: ConnectorTeam? = nil,
                ownerId: String = "", allowed: Bool = true, canEdit: Bool = true, account: ConnectorAccount? = nil) {
        self.id = id; self.name = name; self.url = url; self.description = description; self.auth = auth; self.scope = scope; self.team = team
        self.ownerId = ownerId; self.allowed = allowed; self.canEdit = canEdit; self.account = account
    }
}

public struct ConnectorCatalogEntry: Decodable, Sendable, Hashable, Identifiable {
    public var key: String
    public var name: String
    public var url: String
    public var description: String
    public var allowed: Bool
    public var id: String { key }
}

public struct ConnectorTeamChoice: Decodable, Sendable, Hashable { public var id: String; public var canManage: Bool }

public struct ConnectorsState: Decodable, Sendable, Hashable {
    public var policy: ConnectorPolicy
    public var canAdmin: Bool
    public var connectors: [MCPConnector]
    public var catalog: [ConnectorCatalogEntry]
    public var teams: [ConnectorTeamChoice]
    public var redirectUri: String?
    public init(policy: ConnectorPolicy = .init(), canAdmin: Bool = false, connectors: [MCPConnector] = [], catalog: [ConnectorCatalogEntry] = [], teams: [ConnectorTeamChoice] = []) {
        self.policy = policy; self.canAdmin = canAdmin; self.connectors = connectors; self.catalog = catalog; self.teams = teams
    }
}

/// What the settings pages show and allow.
public enum ConnectorRules {
    /// The sign-in page Tangent may open in the browser: an `https://` or `http://` address
    /// with a host, nothing else (`file:`, app schemes, `javascript:`). The server checks the
    /// provider's addresses too; this keeps a hostile answer from opening anything locally.
    public static func signInURL(_ s: String) -> URL? {
        guard let u = URL(string: s.trimmingCharacters(in: .whitespaces)), let scheme = u.scheme?.lowercased(),
              scheme == "https" || scheme == "http", let host = u.host, !host.isEmpty else { return nil }
        return u
    }

    /// The workspace directory, by name.
    public static func directory(_ s: ConnectorsState) -> [MCPConnector] {
        s.connectors.filter { $0.scope == "workspace" }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Agent personalization's list: what I can connect (the directory, mine, my teams'), the ones
    /// I connected first.
    public static func mine(_ s: ConnectorsState, me: String?) -> [MCPConnector] {
        s.connectors
            .filter { k in k.scope == "workspace" || (k.scope == "personal" && k.ownerId == me) || (k.scope == "team" && s.teams.contains { t in t.id == k.team?.id }) }
            .sorted { a, b in
                if (a.account != nil) != (b.account != nil) { return a.account != nil }
                return a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
            }
    }

    public static func team(_ s: ConnectorsState, _ teamId: String) -> [MCPConnector] {
        s.connectors.filter { $0.scope == "team" && $0.team?.id == teamId }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    public static func mayShare(_ s: ConnectorsState, team: String) -> Bool { s.teams.contains { $0.id == team && $0.canManage } }

    /// The row's state line.
    public static func status(_ k: MCPConnector, policy: ConnectorPolicy) -> String {
        if !policy.enabled { return "Connectors are off" }
        if !k.allowed { return "Not in the connector directory" }
        guard let a = k.account else { return "Not connected" }
        if a.status == "expired" { return "Sign in again" }
        let n = a.tools.count
        return "Connected · \(n) tool\(n == 1 ? "" : "s")"
    }

    public static func whose(_ k: MCPConnector) -> String {
        switch k.scope {
        case "workspace": "Workspace directory"
        case "team": k.team.map { "Shared with \($0.name)" } ?? "Team"
        default: "Added by you"
        }
    }

    public static func authTitle(_ auth: String) -> String {
        switch auth {
        case "custom_oauth": "Custom OAuth"
        case "headers": "Authentication headers"
        default: "OAuth"
        }
    }

    /// The tool list as the detail shows it: the first `limit` unless all are shown.
    public static func shown(_ tools: [ConnectorTool], all: Bool, limit: Int = 5) -> [ConnectorTool] { all ? tools : Array(tools.prefix(limit)) }

    /// The catalog entries that match what was typed.
    public static func search(_ catalog: [ConnectorCatalogEntry], _ q: String) -> [ConnectorCatalogEntry] {
        let q = q.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return catalog }
        return catalog.filter { $0.name.localizedCaseInsensitiveContains(q) || $0.description.localizedCaseInsensitiveContains(q) }
    }

    /// Headers typed one per line as `Name: value`.
    public static func headers(_ text: String) -> [String: String] {
        var out: [String: String] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            guard let colon = line.firstIndex(of: ":") else { continue }
            let k = line[..<colon].trimmingCharacters(in: .whitespaces)
            let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            if !k.isEmpty { out[k] = v }
        }
        return out
    }
}

/// One connector attached to an automation (`capabilities.connectors`).
public struct AutomationConnector: Equatable, Sendable, Hashable, Identifiable {
    public var id: String
    /// nil: every tool.
    public var tools: [String]?
    public var autoApprove: Bool
    public var approvedTools: [String]

    public init(id: String, tools: [String]? = nil, autoApprove: Bool = false, approvedTools: [String] = []) {
        self.id = id; self.tools = tools; self.autoApprove = autoApprove; self.approvedTools = approvedTools
    }

    public init?(_ j: JSON) {
        guard let o = j.object, let id = o["id"]?.string else { return nil }
        self.init(id: id, tools: o["tools"]?.array?.compactMap(\.string), autoApprove: o["auto_approve"]?.bool ?? false, approvedTools: o["approved_tools"]?.array?.compactMap(\.string) ?? [])
    }

    public var json: JSON {
        ["id": .string(id), "tools": tools.map { .array($0.map(JSON.string)) } ?? .null, "auto_approve": .bool(autoApprove), "approved_tools": .array(approvedTools.map(JSON.string))]
    }

    public func uses(_ tool: String) -> Bool { tools?.contains(tool) ?? true }
    public func alwaysApproved(_ tool: String) -> Bool { autoApprove || approvedTools.contains(tool) }

    /// Turn a tool on or off for the automation (`all` are the connector's tools).
    public mutating func setUses(_ tool: String, _ on: Bool, all: [String]) {
        var list = tools ?? all
        if on { if !list.contains(tool) { list.append(tool) } } else { list.removeAll { $0 == tool } }
        tools = Set(list) == Set(all) ? nil : all.filter { list.contains($0) }
        if !on { approvedTools.removeAll { $0 == tool } }
    }

    public mutating func setAlwaysApproved(_ tool: String, _ on: Bool) {
        if on { if !approvedTools.contains(tool) { approvedTools.append(tool) } } else { approvedTools.removeAll { $0 == tool } }
    }

    /// "All 5 tools" / "2 of 5 tools", and how approvals work.
    public func summary(toolCount: Int) -> String {
        let chosen = tools.map { "\($0.count) of \(toolCount) tools" } ?? "All \(toolCount) tools"
        let approval = autoApprove ? "every call approved automatically" : approvedTools.isEmpty ? "calls need approval" : "\(approvedTools.count) always approved"
        return "\(chosen) · \(approval)"
    }
}

public enum ConnectorsAPI {
    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    private static func send(_ c: ServerConfig, _ path: String, _ method: String, _ body: [String: Any]? = nil, session: URLSession) async throws -> Data {
        try await Membership.send(c.url, path, method: method, body: body.map { (try? JSONSerialization.data(withJSONObject: $0)) ?? Data("{}".utf8) }, token: c.token, session: session)
    }

    public static func decodeState(_ data: Data) throws -> ConnectorsState { try decoder.decode(ConnectorsState.self, from: data) }

    public static func state(_ c: ServerConfig, session: URLSession = .shared) async throws -> ConnectorsState {
        try decodeState(try await send(c, "/api/agent/connectors", "GET", session: session))
    }

    public static func setPolicy(_ c: ServerConfig, enabled: Bool? = nil, mode: String? = nil, session: URLSession = .shared) async throws {
        var b: [String: Any] = [:]
        if let enabled { b["enabled"] = enabled }
        if let mode { b["mode"] = mode }
        _ = try await send(c, "/api/agent/connectors/policy", "PUT", b, session: session)
    }

    /// Add one: `scope` workspace (the directory, admins), personal or team (with `teamId`).
    @discardableResult
    public static func add(_ c: ServerConfig, url: String? = nil, catalogKey: String? = nil, name: String? = nil, scope: String, teamId: String? = nil,
                           auth: String? = nil, clientId: String? = nil, clientSecret: String? = nil, session: URLSession = .shared) async throws -> MCPConnector {
        var b: [String: Any] = ["scope": scope]
        if let url { b["url"] = url }
        if let catalogKey { b["catalog_key"] = catalogKey }
        if let name, !name.isEmpty { b["name"] = name }
        if let teamId { b["team_id"] = teamId }
        if let auth { b["auth"] = auth }
        if let clientId, !clientId.isEmpty { b["client_id"] = clientId }
        if let clientSecret, !clientSecret.isEmpty { b["client_secret"] = clientSecret }
        return try decoder.decode(MCPConnector.self, from: try await send(c, "/api/agent/connectors", "POST", b, session: session))
    }

    public enum Connect: Equatable, Sendable {
        case connected
        /// Open this page to sign in; the account appears once the sign-in comes back.
        case signIn(URL)
    }

    public static func connect(_ c: ServerConfig, id: String, headers: [String: String] = [:], session: URLSession = .shared) async throws -> Connect {
        let data = try await send(c, "/api/agent/connectors/\(id)/connect", "POST", headers.isEmpty ? [:] : ["headers": headers], session: session)
        let o = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
        if let s = o["authorize_url"] as? String {
            guard let u = ConnectorRules.signInURL(s) else { throw Membership.Failure(status: 502, message: "the server sent a sign-in address Tangent won't open") }
            return .signIn(u)
        }
        return .connected
    }

    public static func disconnect(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await send(c, "/api/agent/connectors/\(id)/account", "DELETE", session: session)
    }

    public static func remove(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await send(c, "/api/agent/connectors/\(id)", "DELETE", session: session)
    }

    public static func rename(_ c: ServerConfig, id: String, name: String, session: URLSession = .shared) async throws {
        _ = try await send(c, "/api/agent/connectors/\(id)", "PUT", ["name": name], session: session)
    }

    /// List the server's tools again with my account.
    public static func refreshTools(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> MCPConnector {
        try decoder.decode(MCPConnector.self, from: try await send(c, "/api/agent/connectors/\(id)/tools", "GET", session: session))
    }

    /// Approve or deny a connector call an automation run waits on (AUTO-25).
    public static func decide(_ c: ServerConfig, run: String, approval: String, approve: Bool, session: URLSession = .shared) async throws {
        _ = try await send(c, "/api/automation-runs/\(run)/approvals/\(approval)", "POST", ["decision": approve ? "approve" : "deny"], session: session)
    }
}
