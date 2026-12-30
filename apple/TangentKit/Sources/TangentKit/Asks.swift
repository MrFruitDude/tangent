import Foundation

// Asks (server/src/asks.rs): requests from people who may have no account, filed as issues in a
// team's triage through an intake channel. The server owns the rules (team templates only,
// private Asks in private teams only, the advanced switches, who may manage the
// configuration); these types decode its rows and build the edits Settings › Asks sends.

/// The Asks switch and feature level (one row, id `asks`). Guests never receive it.
public struct AsksSettings: Record {
    public static let entity = "asks_settings"
    public static let rowId = "asks"
    public let id: String
    public var enabled: Bool
    /// `basic` or `advanced`: the self-hosted stand-in for plan tiers.
    public var level: String
    /// Portal pages and their forms (advanced only).
    public var webForms: Bool
    /// Auto-creating an Ask from every message in a Slack channel (advanced only).
    public var slackAdvanced: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string else { return nil }
        self.id = id
        enabled = row["enabled"]?.bool ?? false
        level = row["level"]?.string ?? "basic"
        webForms = row["web_forms"]?.bool ?? false
        slackAdvanced = row["slack_advanced"]?.bool ?? false
    }

    public var isAdvanced: Bool { level == "advanced" }
    public var allowsWebForms: Bool { isAdvanced && webForms }
    public var allowsSlackAdvanced: Bool { isAdvanced && slackAdvanced }
}

/// Where a channel's requests come from.
public enum IntakeChannelKind: String, CaseIterable, Sendable {
    case slack, `private`, email, portal, api

    public var title: String {
        switch self {
        case .slack: "Slack channel"
        case .private: "Private Asks"
        case .email: "Email address"
        case .portal: "Web form"
        case .api: "HTTP intake"
        }
    }

    public var glyph: String {
        switch self {
        case .slack: "number"
        case .private: "lock"
        case .email: "envelope"
        case .portal: "globe"
        case .api: "link"
        }
    }
}

/// One team a channel files into, and the team templates turned on for it there.
public struct IntakeChannelTeam: Hashable, Sendable {
    public var teamId: String
    public var templateIds: [String]

    public init(teamId: String, templateIds: [String] = []) {
        self.teamId = teamId
        self.templateIds = templateIds
    }

    var json: JSON { .object(["team_id": .string(teamId), "template_ids": .from(templateIds)]) }
}

public struct IntakeChannel: Record {
    public static let entity = "intake_channels"
    public static let privateId = "private-asks"
    /// "All public Slack channels": every public channel the Slack app is in (server chat/asks.rs).
    public static let publicSlackId = "slack-public"
    public let id: String
    public var name: String
    public var kind: IntakeChannelKind
    public var externalRef: String?
    public var teams: [IntakeChannelTeam]
    public var defaultTemplateId: String?
    public var defaultTeamId: String?
    public var allowNoTemplate: Bool
    public var autoCreate: Bool
    public var createdAt: String

    public init?(row: Row) {
        guard let id = row["id"]?.string else { return nil }
        self.id = id
        name = row["name"]?.string ?? ""
        kind = row["kind"]?.string.flatMap(IntakeChannelKind.init(rawValue:)) ?? .api
        externalRef = row["external_ref"]?.string
        teams = (row["teams"]?.array ?? []).compactMap { t in
            guard let team = t.object?["team_id"]?.string else { return nil }
            return IntakeChannelTeam(teamId: team, templateIds: (t.object?["template_ids"]?.array ?? []).compactMap(\.string))
        }
        defaultTemplateId = row["default_template_id"]?.string
        defaultTeamId = row["default_team_id"]?.string
        allowNoTemplate = row["allow_no_template"]?.bool ?? true
        autoCreate = row["auto_create"]?.bool ?? false
        createdAt = row["created_at"]?.string ?? ""
    }

    public var isPrivate: Bool { kind == .private }
    /// A reserved channel the server makes and never deletes.
    public var isReserved: Bool { id == Self.privateId || id == Self.publicSlackId }
    public func team(_ id: String) -> IntakeChannelTeam? { teams.first { $0.teamId == id } }
}

/// One request: the issue it became, the channel, and who asked.
public struct AskRecord: Record {
    public static let entity = "asks"
    public let id: String
    public var teamId: String
    public var issueId: String
    public var channelId: String?
    public var source: String
    public var requesterName: String?
    public var requesterEmail: String?
    public var requesterExternalId: String?
    public var requesterUserId: String?
    public var isPrivate: Bool
    public var templateId: String?
    public var createdAt: String

    public init?(row: Row) {
        guard let id = row["id"]?.string, let issue = row["issue_id"]?.string else { return nil }
        self.id = id
        issueId = issue
        teamId = row["team_id"]?.string ?? ""
        channelId = row["channel_id"]?.string
        source = row["source"]?.string ?? "api"
        requesterName = row["requester_name"]?.string
        requesterEmail = row["requester_email"]?.string
        requesterExternalId = row["requester_external_id"]?.string
        requesterUserId = row["requester_user_id"]?.string
        isPrivate = row["private"]?.bool ?? false
        templateId = row["template_id"]?.string
        createdAt = row["created_at"]?.string ?? ""
    }

    /// How the requester reads: their name, else their email, else the channel's id for them.
    public var requesterLabel: String { requesterName ?? requesterEmail ?? requesterExternalId ?? "Someone" }
}

/// The rules Settings › Asks follows before it sends an edit (the server checks them again).
public enum AsksRules {
    /// Templates that can be turned on for `team` in a channel: that team's own templates.
    /// Workspace templates do not qualify.
    public static func eligibleTemplates(team: String, in templates: [IssueTemplate]) -> [IssueTemplate] {
        templates.filter { $0.teamId == team }.sorted { ($0.sortOrder, $0.name) < ($1.sortOrder, $1.name) }
    }

    /// Teams that may be connected: not deleted, and private ones only for Private Asks. A team
    /// without triage takes its Asks into its default status, so triage is not required.
    @MainActor
    public static func connectableTeams(_ channel: IntakeChannel, in ws: Workspace) -> [Team] {
        ws.allTeamsSorted.filter { t in
            t.deletedAt == nil && channel.team(t.id) == nil && (!channel.isPrivate || t.isPrivate)
        }
    }

    /// Why a team cannot be connected, or nil.
    @MainActor
    public static func connectProblem(_ channel: IntakeChannel, team: Team, in ws: Workspace) -> String? {
        if channel.isPrivate && !team.isPrivate { return "Private Asks file into private teams only." }
        return nil
    }

    /// The channel's teams with one template turned on or off. Turning off the channel's default
    /// template also clears the default (returned as the second value).
    public static func toggling(_ channel: IntakeChannel, team: String, template: String) -> (teams: [IntakeChannelTeam], clearDefault: Bool) {
        var teams = channel.teams
        guard let i = teams.firstIndex(where: { $0.teamId == team }) else { return (teams, false) }
        if let j = teams[i].templateIds.firstIndex(of: template) {
            teams[i].templateIds.remove(at: j)
            return (teams, channel.defaultTemplateId == template)
        }
        teams[i].templateIds.append(template)
        return (teams, false)
    }

    /// Whether a channel can turn every message into an Ask, and what stands in the way. The
    /// workspace switch ("Create an Ask from every message", advanced level) makes it possible;
    /// each Slack channel then turns it on for itself (`intake_channels.auto_create`).
    public enum AutoCreate: Equatable, Sendable {
        /// Only Slack channels have messages to turn into Asks.
        case slackOnly
        /// The feature level is Basic.
        case needsAdvanced
        /// Advanced, but the workspace switch is off.
        case needsWorkspaceSwitch
        case available
    }

    public static func autoCreate(_ channel: IntakeChannel, settings: AsksSettings?) -> AutoCreate {
        if channel.kind != .slack { return .slackOnly }
        guard let s = settings, s.isAdvanced else { return .needsAdvanced }
        return s.slackAdvanced ? .available : .needsWorkspaceSwitch
    }

    /// Whether the channel files an Ask from every message right now: its own switch and the
    /// workspace's (the server checks both on each message).
    public static func autoCreates(_ channel: IntakeChannel, settings: AsksSettings?) -> Bool {
        channel.autoCreate && autoCreate(channel, settings: settings) == .available
    }

    /// The channel row's explanation of its auto-create switch.
    public static func autoCreateDetail(_ channel: IntakeChannel, settings: AsksSettings?) -> String {
        switch autoCreate(channel, settings: settings) {
        case .slackOnly: "Only Slack channels can create an Ask from every message."
        case .needsAdvanced: "Needs the Advanced feature level and “Create an Ask from every message” in General."
        case .needsWorkspaceSwitch:
            channel.autoCreate
                ? "On for this channel, but paused: turn on “Create an Ask from every message” in General."
                : "Turn on “Create an Ask from every message” in General first."
        case .available: "Every new top-level message in this channel becomes an Ask, using the default template."
        }
    }

    /// The workspace switch's explanation: what it does and which channels use it.
    @MainActor
    public static func workspaceAutoCreateDetail(_ ws: Workspace) -> String {
        let base = "Lets Slack channels turn each new message into an Ask. Turn it on per channel below. Advanced level only."
        let on = ws.intakeChannels.filter { $0.kind == .slack && $0.autoCreate }.map(\.name)
        guard !on.isEmpty else { return base }
        let names = on.count <= 2 ? on.joined(separator: " and ") : "\(on.count) channels"
        return base + (ws.asksSettings?.allowsSlackAdvanced == true ? " On in \(names)." : " Turned on in \(names), paused while this is off.")
    }

    /// What a channel row says under its name: teams and templates.
    @MainActor
    public static func summary(_ channel: IntakeChannel, in ws: Workspace) -> String {
        if channel.teams.isEmpty { return "No teams connected" }
        let names = channel.teams.compactMap { ws.teams[$0.teamId]?.name }.joined(separator: ", ")
        let count = channel.teams.reduce(0) { $0 + $1.templateIds.count }
        let templates = count == 0 ? "no templates" : count == 1 ? "1 template" : "\(count) templates"
        return "\(names) · \(templates)"
    }
}

extension Workspace {
    // MARK: Reading

    public var asksSettings: AsksSettings? {
        indexed("asksSettings", on: [AsksSettings.entity]) { rawRows(AsksSettings.entity)[AsksSettings.rowId].flatMap(AsksSettings.init(row:)) }
    }

    /// Private Asks first, then the others by name.
    public var intakeChannels: [IntakeChannel] {
        indexed("intakeChannels", on: [IntakeChannel.entity]) {
            rawRows(IntakeChannel.entity).values.compactMap(IntakeChannel.init(row:)).sorted { a, b in
                if a.isPrivate != b.isPrivate { return a.isPrivate }
                return (a.name.lowercased(), a.createdAt) < (b.name.lowercased(), b.createdAt)
            }
        }
    }

    public func intakeChannel(_ id: String) -> IntakeChannel? { intakeChannels.first { $0.id == id } }

    public var asks: [String: AskRecord] {
        indexed("asks", on: [AskRecord.entity]) { rawRows(AskRecord.entity).compactMapValues(AskRecord.init(row:)) }
    }

    /// The request an issue was filed from, when it came in as an Ask.
    public func ask(forIssue issueId: String) -> AskRecord? {
        indexed("asksByIssue") { Dictionary(asks.values.map { ($0.issueId, $0) }, uniquingKeysWith: { a, _ in a }) }[issueId]
    }

    // MARK: Editing

    public func updateAsksSettings(_ fields: Row) {
        guard asksSettings != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: AsksSettings.entity, id: AsksSettings.rowId, kind: "update", data: fields)])
    }

    @discardableResult
    public func createIntakeChannel(name: String, kind: IntakeChannelKind, externalRef: String? = nil, teams: [IntakeChannelTeam] = []) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["name": .string(name), "kind": .string(kind.rawValue), "teams": .array(teams.map(\.json))]
        if let externalRef, !externalRef.isEmpty { data["external_ref"] = .string(externalRef) }
        submit([Mutation(entity: IntakeChannel.entity, id: id, kind: "create", data: data)])
        return id
    }

    public func updateIntakeChannel(_ id: String, _ fields: Row) {
        guard intakeChannel(id) != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: IntakeChannel.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteIntakeChannel(_ id: String) {
        guard let c = intakeChannel(id), !c.isPrivate else { return }
        submit([Mutation(entity: IntakeChannel.entity, id: id, kind: "delete")])
    }

    public func connectTeam(_ teamId: String, to channelId: String) {
        guard let c = intakeChannel(channelId), c.team(teamId) == nil else { return }
        updateIntakeChannel(channelId, ["teams": .array((c.teams + [IntakeChannelTeam(teamId: teamId)]).map(\.json))])
    }

    public func disconnectTeam(_ teamId: String, from channelId: String) {
        guard let c = intakeChannel(channelId), c.team(teamId) != nil else { return }
        updateIntakeChannel(channelId, ["teams": .array(c.teams.filter { $0.teamId != teamId }.map(\.json))])
    }

    public func toggleAskTemplate(_ templateId: String, team: String, in channelId: String) {
        guard let c = intakeChannel(channelId) else { return }
        let (teams, clear) = AsksRules.toggling(c, team: team, template: templateId)
        var data: Row = ["teams": .array(teams.map(\.json))]
        if clear { data["default_template_id"] = .null }
        updateIntakeChannel(channelId, data)
    }

    /// Turn a Slack channel's "every message becomes an Ask" on or off. Turning it on is only
    /// sent when the workspace allows it (the server refuses otherwise); turning it off always is.
    @discardableResult
    public func setAskAutoCreate(_ channelId: String, _ on: Bool) -> Bool {
        guard let c = intakeChannel(channelId), c.autoCreate != on else { return false }
        if on, AsksRules.autoCreate(c, settings: asksSettings) != .available { return false }
        updateIntakeChannel(channelId, ["auto_create": .bool(on)])
        return true
    }

    /// Set (or, with nil, clear) the template used for Asks created automatically.
    public func setDefaultAskTemplate(_ templateId: String?, in channelId: String) {
        updateIntakeChannel(channelId, ["default_template_id": .from(templateId)])
    }
}

/// One of a channel's intake tokens (`docs/integrations/asks.md`). A channel has any number;
/// each transport gets its own, so revoking one never cuts off the others. The secret and its
/// URL come back only when the token is made.
public struct AskToken: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var name: String
    /// The transport authenticates each requester itself (Slack's verified email, a signed-in
    /// portal), so the server may link Asks to accounts and list a requester's Asks.
    public var vouchesForRequesters: Bool
    public var createdBy: String?
    public var createdAt: String
    public var lastUsedAt: String?
    /// Shown once, right after the token is made.
    public var secret: String?
    public var url: String?

    enum CodingKeys: String, CodingKey {
        case id, name, url
        case vouchesForRequesters = "vouches_for_requesters"
        case createdBy = "created_by", createdAt = "created_at", lastUsedAt = "last_used_at"
        case secret = "token"
    }
}

extension AsksRules {
    /// A token row's second line: who made it, when, and when it was last used.
    public static func tokenDetail(_ t: AskToken, creator: String?, now: Date = Date()) -> String {
        func ago(_ s: String?) -> String? {
            s.flatMap(Dates.parse).map { d in
                now.timeIntervalSince(d) < 60 ? "just now" : RelativeDateTimeFormatter().localizedString(for: d, relativeTo: now)
            }
        }
        var parts: [String] = []
        if t.vouchesForRequesters { parts.append("Vouches for requesters") }
        parts.append("Created " + [creator.map { "by \($0)" }, ago(t.createdAt)].compactMap { $0 }.joined(separator: " "))
        parts.append(ago(t.lastUsedAt).map { "Last used \($0)" } ?? "Never used")
        return parts.joined(separator: " · ")
    }
}

/// HTTP calls of Settings › Asks.
public enum AsksAPI {
    /// A channel's tokens, newest first, without secrets. 404 when I can't see one of its teams.
    public static func tokens(_ c: ServerConfig, channel: String, session: URLSession = .shared) async throws -> [AskToken] {
        struct List: Decodable { var tokens: [AskToken] }
        let data = try await Membership.send(c.url, "/api/asks/channels/\(channel)/tokens", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(List.self, from: data).tokens
    }

    /// A new named token for a channel; its secret and URL are shown once. Other tokens keep working.
    public static func createToken(_ c: ServerConfig, channel: String, name: String, vouches: Bool, session: URLSession = .shared) async throws -> AskToken {
        let body = try JSONSerialization.data(withJSONObject: ["name": name, "vouches_for_requesters": vouches])
        let data = try await Membership.send(c.url, "/api/asks/channels/\(channel)/tokens", method: "POST", body: body, token: c.token, session: session)
        return try JSONDecoder().decode(AskToken.self, from: data)
    }

    /// The token stops working at once.
    public static func revokeToken(_ c: ServerConfig, channel: String, token: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/asks/channels/\(channel)/tokens/\(token)", method: "DELETE", body: nil, token: c.token, session: session)
    }
}
