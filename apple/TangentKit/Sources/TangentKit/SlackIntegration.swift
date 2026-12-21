import Foundation

/// The Slack connector as Settings shows it (`GET /api/slack`, server `chat/slack.rs`): whether
/// the server has a Slack app, the connected workspace, your own linked account, channel routes
/// for teams, projects and initiatives, and Asks channels.
public struct SlackStatus: Decodable, Sendable, Equatable {
    public struct Configured: Decodable, Sendable, Equatable {
        /// The server has the app's client id and secret (people can install).
        public var install: Bool
        /// The server has the signing secret (callbacks are accepted).
        public var signing: Bool
    }

    public struct URLs: Decodable, Sendable, Equatable {
        public var events: String
        public var interactions: String
        public var redirect: String
    }

    public struct Install: Decodable, Sendable, Equatable {
        public var workspaceId: String
        public var workspaceName: String?
        public var scopes: [String]
        public var missingScopes: [String]
        public var needsReauthorize: Bool
        public var unfurls: Bool
        public var installedBy: String?
        public var installedAt: String?
        public var status: String?
        public var lastError: String?
        /// My own link in this workspace, when the server sends it per install.
        public var me: Me?
    }

    public struct Me: Decodable, Sendable, Equatable {
        public var linked: Bool
        public var dm: Bool
        public var externalUserId: String?
        public var confirmed: Bool?
    }

    public struct Asks: Decodable, Sendable, Equatable, Identifiable {
        public var channelId: String
        public var channelName: String?
        public var teamId: String
        public var teamKey: String
        public var teamName: String
        /// The Slack workspace the channel is in (servers before several installs omit it).
        public var workspaceId: String?
        public var id: String { channelId }
        public var channelLabel: String { SlackChannel.label(id: channelId, name: channelName) }
    }

    public var configured: Configured
    public var canManage: Bool
    public var urls: URLs
    public var botScopes: [String]
    public var install: Install?
    /// Every installed Slack workspace. Servers that know only one send `install` alone.
    public var installs: [Install]?
    public var me: Me
    public var subscriptions: [SlackRoute]
    public var asks: [Asks]
    /// Workspace-wide Slack settings (servers before them omit it).
    public var settings: Settings?

    /// Agent guidance, Workflow Builder, issue-ID links, project channels, templates and the
    /// MCP address for Slack's assistant (server `chat/extras.rs`).
    public struct Settings: Decodable, Sendable, Equatable {
        public struct Template: Decodable, Sendable, Equatable, Identifiable {
            public var id: String
            public var name: String
            public var teamId: String?
        }
        public var agentGuidance: String
        public var workflowMentions: Bool
        public var issueIdLinks: Bool
        public var projectChannels: Bool
        public var templates: [Template]
        public var maxTemplates: Int
        public var mcpUrl: String

        /// Whether another template can be offered in Slack.
        public var canAddTemplate: Bool { templates.count < maxTemplates }

        /// The template ids with `id` added (at the end) or removed.
        public func templateIds(toggling id: String) -> [String] {
            let ids = templates.map(\.id)
            return ids.contains(id) ? ids.filter { $0 != id } : ids + [id]
        }

        /// "2 of 10 templates" for the row's detail.
        public var templatesSummary: String {
            templates.isEmpty ? "No templates offered yet" : "\(templates.map(\.name).joined(separator: ", ")) · \(templates.count) of \(maxTemplates)"
        }
    }

    public static func decode(_ data: Data) throws -> SlackStatus {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(SlackStatus.self, from: data)
    }

    /// Routes to channels for one team, project or initiative; with `workspace`, only that Slack
    /// workspace's (routes that don't say which workspace count for every one).
    public func routes(_ kind: SlackRoute.Kind, _ targetId: String, workspace: String? = nil) -> [SlackRoute] {
        subscriptions.filter { $0.targetKind == kind && $0.targetId == targetId && (workspace == nil || $0.workspaceId == nil || $0.workspaceId == workspace) }
    }

    /// Every installed Slack workspace, in install order.
    public var allInstalls: [Install] { installs ?? install.map { [$0] } ?? [] }

    /// The install settings act on: the chosen one while it is installed, else the first.
    public func chosen(_ workspaceId: String?) -> Install? {
        allInstalls.first { $0.workspaceId == workspaceId } ?? allInstalls.first
    }

    /// My link in one install: what the server sent for it, else the top-level `me` when it is
    /// the install that answer describes.
    public func me(in install: Install) -> Me {
        if let m = install.me { return m }
        return install.workspaceId == (self.install ?? allInstalls.first)?.workspaceId ? me : Me(linked: false, dm: false)
    }

    /// What one install's part of the settings page shows: its routes and Asks channels.
    public func scoped(to workspaceId: String) -> (routes: [SlackRoute], asks: [Asks]) {
        (subscriptions.filter { $0.workspaceId == nil || $0.workspaceId == workspaceId },
         asks.filter { $0.workspaceId == nil || $0.workspaceId == workspaceId })
    }

    /// The one line under the section title.
    public var summary: String {
        guard configured.install && configured.signing else { return "This server has no Slack app yet. Create one and set its credentials; see docs/integrations/slack.md." }
        guard let i = install else { return "Not connected." }
        let name = i.workspaceName ?? i.workspaceId
        if i.status == "error" { return "Connected to \(name), but Slack is failing\(i.lastError.map { ": \($0)" } ?? ".")" }
        if i.needsReauthorize { return "Connected to \(name). Slack needs new permissions: reauthorize to grant \(i.missingScopes.joined(separator: ", "))." }
        return "Connected to \(name)\(i.installedBy.map { " by \($0)" } ?? "")."
    }
}

/// A channel that hears a team's, project's or initiative's activity.
public struct SlackRoute: Decodable, Sendable, Equatable, Identifiable {
    public enum Kind: String, Decodable, Sendable, CaseIterable { case team, project, initiative, view }

    public var id: String
    public var targetKind: Kind
    public var targetId: String
    public var targetName: String?
    public var channelId: String
    public var channelName: String?
    public var events: [String]
    /// The Slack workspace the channel is in.
    public var workspaceId: String?

    public var channelLabel: String { SlackChannel.label(id: channelId, name: channelName) }

    /// The events a channel can hear for a kind, with their titles, in menu order.
    public static func events(for kind: Kind, projectView: Bool = false) -> [(id: String, title: String)] {
        switch kind {
        case .team: [("issue_created", "New issues"), ("issue_status", "Status changes"), ("issue_comment", "Comments"), ("project_update", "Project updates")]
        case .project: [("issue_created", "New issues"), ("issue_status", "Issue status changes"), ("issue_comment", "Comments"), ("project_update", "Project updates"), ("project_status", "Project status")]
        case .initiative: [("initiative_update", "Initiative updates"), ("initiative_status", "Initiative status"), ("project_added", "Projects added")]
        case .view where projectView: [("project_view_entered", "Projects added"), ("project_view_changed", "Projects changed")]
        case .view: [("view_entered", "Issues added"), ("view_closed", "Completed or canceled")]
        }
    }

    // Both kinds of saved view use the same wire target. The server only permits
    // a nonempty set of events from one kind, including on partially enabled routes.
    public var availableEvents: [(id: String, title: String)] {
        Self.events(for: targetKind, projectView: events.contains { $0.hasPrefix("project_view_") })
    }

    /// "New issues, Comments" (or "Everything" when all are on).
    public var eventsSummary: String {
        let all = availableEvents
        if all.allSatisfy({ events.contains($0.id) }) { return "Everything" }
        return all.filter { events.contains($0.id) }.map(\.title).joined(separator: ", ")
    }

    /// `events` with `event` switched on or off, in menu order.
    public static func toggled(_ events: [String], _ event: String, kind: Kind) -> [String] {
        var set = Set(events)
        if set.contains(event) { set.remove(event) } else { set.insert(event) }
        let projectView = event.hasPrefix("project_view_") || events.contains { $0.hasPrefix("project_view_") }
        return Self.events(for: kind, projectView: projectView).map(\.id).filter(set.contains)
    }
}

public struct SlackChannel: Decodable, Sendable, Equatable, Identifiable, Hashable {
    public var id: String
    public var name: String

    public init(id: String, name: String) {
        self.id = id
        self.name = name
    }

    public static func label(id: String, name: String?) -> String {
        "#\(name ?? id)"
    }
}

/// A preview card for a Tangent address (`GET /api/link-preview`).
public struct LinkCard: Decodable, Sendable, Equatable {
    public struct Field: Decodable, Sendable, Equatable {
        public var label: String
        public var value: String
    }

    public var kind: String
    public var url: String
    public var title: String
    public var summary: String?
    public var fields: [Field]
}

/// One Slack settings call, naming the install it acts on. `workspace_id` goes in the body (or
/// the query for GET and DELETE); servers that know one install ignore it and act on theirs.
public struct SlackRequest: Equatable, Sendable {
    public var path: String
    public var method: String
    public var body: [String: JSON]?

    init(_ path: String, _ method: String = "GET", workspace: String?, body: [String: JSON]? = nil) {
        self.method = method
        if let workspace, method == "GET" || method == "DELETE" || body == nil {
            var c = URLComponents()
            c.path = path
            c.queryItems = [URLQueryItem(name: "workspace_id", value: workspace)]
            self.path = c.string ?? path
            self.body = body
        } else {
            self.path = path
            var b = body
            if let workspace { b?["workspace_id"] = .string(workspace) }
            self.body = b
        }
    }

    public static func channels(workspace: String?) -> SlackRequest { .init("/api/slack/channels", workspace: workspace) }
    public static func install(workspace: String?) -> SlackRequest { .init("/api/slack/install", "POST", workspace: workspace, body: [:]) }
    public static func connectMe(workspace: String?) -> SlackRequest { .init("/api/slack/connect", "POST", workspace: workspace, body: [:]) }
    public static func disconnect(workspace: String?) -> SlackRequest { .init("/api/slack/install", "DELETE", workspace: workspace) }
    public static func unfurls(_ on: Bool, workspace: String?) -> SlackRequest { .init("/api/slack/settings", "PATCH", workspace: workspace, body: ["unfurls": .bool(on)]) }
    /// A workspace-wide Slack setting (`agent_guidance`, `workflow_mentions`, `issue_id_links`,
    /// `project_channels`, `templates`).
    public static func setting(_ key: String, _ value: JSON) -> SlackRequest { .init("/api/slack/settings", "PATCH", workspace: nil, body: [key: value]) }
    public static func directMessages(_ on: Bool, workspace: String?) -> SlackRequest { .init("/api/slack/me", "PATCH", workspace: workspace, body: ["dm": .bool(on)]) }
    public static func unlinkMe(workspace: String?) -> SlackRequest { .init("/api/slack/me", "DELETE", workspace: workspace) }
    public static func saveRoute(kind: SlackRoute.Kind, targetId: String, channel: SlackChannel, events: [String], workspace: String?) -> SlackRequest {
        .init("/api/slack/subscriptions", "POST", workspace: workspace, body: [
            "target_kind": .string(kind.rawValue), "target_id": .string(targetId), "channel_id": .string(channel.id),
            "channel_name": .string(channel.name), "events": .array(events.map(JSON.string)),
        ])
    }
    public static func saveAsks(channel: SlackChannel, teamId: String, workspace: String?) -> SlackRequest {
        .init("/api/slack/asks", "POST", workspace: workspace, body: ["channel_id": .string(channel.id), "channel_name": .string(channel.name), "team_id": .string(teamId)])
    }
}

extension SyncEngine {
    private func slackCall(_ path: String, method: String = "GET", json: [String: Any]? = nil) async throws -> Data {
        let body = try json.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: body) else { throw SyncError.badResponse(0) }
        return try await send(req)
    }

    private func slackCall(_ r: SlackRequest) async throws -> Data {
        let body = try r.body.map { try JSONEncoder().encode($0) }
        guard let req = request(r.path, method: r.method, body: body) else { throw SyncError.badResponse(0) }
        return try await send(req)
    }

    public func slackStatus() async throws -> SlackStatus {
        try SlackStatus.decode(try await slackCall("/api/slack"))
    }

    /// The Slack page that installs the app (or re-authorizes it). Open it in the browser.
    public func slackInstallURL(workspace: String? = nil) async throws -> URL {
        struct R: Decodable { var url: String }
        let r = try JSONDecoder().decode(R.self, from: try await slackCall(.install(workspace: workspace)))
        guard let u = URL(string: r.url) else { throw SyncError.badResponse(0) }
        return u
    }

    /// The Slack page that links your own Slack account.
    public func slackConnectMeURL(workspace: String? = nil) async throws -> URL {
        struct R: Decodable { var url: String }
        let r = try JSONDecoder().decode(R.self, from: try await slackCall(.connectMe(workspace: workspace)))
        guard let u = URL(string: r.url) else { throw SyncError.badResponse(0) }
        return u
    }

    public func slackDisconnect(workspace: String? = nil) async throws {
        _ = try await slackCall(.disconnect(workspace: workspace))
    }

    public func slackSetUnfurls(_ on: Bool, workspace: String? = nil) async throws -> SlackStatus {
        try SlackStatus.decode(try await slackCall(.unfurls(on, workspace: workspace)))
    }

    /// Change one workspace-wide Slack setting (`SlackRequest.setting`).
    public func slackSetSetting(_ key: String, _ value: JSON) async throws -> SlackStatus {
        try SlackStatus.decode(try await slackCall(.setting(key, value)))
    }

    public func slackSetDirectMessages(_ on: Bool, workspace: String? = nil) async throws -> SlackStatus {
        try SlackStatus.decode(try await slackCall(.directMessages(on, workspace: workspace)))
    }

    public func slackUnlinkMe(workspace: String? = nil) async throws {
        _ = try await slackCall(.unlinkMe(workspace: workspace))
    }

    public func slackChannels(workspace: String? = nil) async throws -> [SlackChannel] {
        struct R: Decodable { var channels: [SlackChannel] }
        return try JSONDecoder().decode(R.self, from: try await slackCall(.channels(workspace: workspace))).channels
    }

    /// Route a target's `events` to a channel (an empty list removes the route).
    public func slackSaveRoute(kind: SlackRoute.Kind, targetId: String, channel: SlackChannel, events: [String], workspace: String? = nil) async throws {
        _ = try await slackCall(.saveRoute(kind: kind, targetId: targetId, channel: channel, events: events, workspace: workspace))
    }

    public func slackDeleteRoute(_ id: String) async throws {
        _ = try await slackCall("/api/slack/subscriptions/\(id)", method: "DELETE")
    }

    public func slackSaveAsks(channel: SlackChannel, teamId: String, workspace: String? = nil) async throws -> SlackStatus {
        try SlackStatus.decode(try await slackCall(.saveAsks(channel: channel, teamId: teamId, workspace: workspace)))
    }

    public func slackDeleteAsks(_ channelId: String) async throws {
        _ = try await slackCall("/api/slack/asks/\(channelId)", method: "DELETE")
    }

    public func linkCard(_ url: String) async throws -> LinkCard {
        var c = URLComponents()
        c.path = "/api/link-preview"
        c.queryItems = [URLQueryItem(name: "url", value: url)]
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(LinkCard.self, from: try await slackCall(c.string ?? "/api/link-preview"))
    }
}

/// The bell on a project's or initiative's page (INT-14). One menu holds both my
/// own following and the Slack channels that hear the page's activity.
public struct NotificationBell: Equatable, Sendable {
    public enum Following: Equatable, Sendable {
        /// I can follow or stop following (projects).
        case toggle(Bool)
        /// News reaches people by role, not by choice (initiatives: owner and creator); the text says who.
        case automatic(String)
    }

    public var kind: SlackRoute.Kind
    public var following: Following
    /// A Slack workspace is installed, so channels can be picked.
    public var slackConnected: Bool
    /// Channels hearing this page now.
    public var routes: [SlackRoute]
    /// Channels that could be added.
    public var addable: [SlackChannel]

    public init(kind: SlackRoute.Kind, targetId: String, following: Following, status: SlackStatus?, channels: [SlackChannel], workspace: String? = nil) {
        self.kind = kind
        self.following = following
        let installed = status.map { !$0.allInstalls.isEmpty } ?? false
        slackConnected = installed
        let routes = installed ? status?.routes(kind, targetId, workspace: workspace) ?? [] : []
        self.routes = routes
        addable = installed ? channels.filter { c in !routes.contains { $0.channelId == c.id } } : []
    }

    /// The button's text: "Following", "Follow" or "Notifications", then the channels, if any
    /// ("Following · #eng", "Follow · 2 channels").
    public var label: String {
        let base: String
        switch following {
        case .toggle(let on): base = on ? "Following" : "Follow"
        case .automatic: base = "Notifications"
        }
        switch routes.count {
        case 0: return base
        case 1: return "\(base) · \(routes[0].channelLabel)"
        default: return "\(base) · \(routes.count) channels"
        }
    }

    /// Drawn as on: I follow, or a channel hears it.
    public var active: Bool {
        if case .toggle(true) = following { return true }
        return !routes.isEmpty
    }

    /// The menu's Slack section title.
    public var slackTitle: String { slackConnected ? "Slack channels" : "Slack isn't connected" }
}
