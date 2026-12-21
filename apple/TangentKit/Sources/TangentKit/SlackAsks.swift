import Foundation

// Asks in Slack (server/src/chat/asks.rs): the Slack options of Asks, the Slack workspaces that
// take Asks, the channels the bot is in, and each Slack intake channel's options (🎫, requester
// pings, its customer). Settings › Asks › Slack reads `GET /api/slack/asks-config` and edits it
// with the calls in `SlackAsksAPI`.

/// Transitions a requester hears about in their Ask's thread.
public enum SlackAskPing: String, CaseIterable, Codable, Sendable {
    case leftTriage = "left_triage"
    case completed
    case canceled

    public var title: String {
        switch self {
        case .leftTriage: "Leaves triage"
        case .completed: "Completed"
        case .canceled: "Canceled"
        }
    }
}

/// Who sees the customer picker on an Ask form in Slack. People from another organization in a
/// shared channel never do.
public enum SlackAskCustomerVisibility: String, CaseIterable, Codable, Sendable {
    case tangentUsers = "tangent_users"
    case slackMembers = "slack_members"
    case membersAndGuestsTemplate = "members_and_guests_template"

    public var title: String {
        switch self {
        case .tangentUsers: "Tangent users only"
        case .slackMembers: "All members of the Slack workspace"
        case .membersAndGuestsTemplate: "Members, and guests when a template asks"
        }
    }
}

public struct SlackAsksConfig: Decodable, Sendable, Equatable {
    public struct Options: Decodable, Sendable, Equatable {
        public var autoJoin: Bool
        public var agent: Bool
        public var externalActions: Bool
        public var customerVisibility: SlackAskCustomerVisibility
        public var unfurls: Bool
    }

    public struct Workspace: Decodable, Sendable, Equatable, Identifiable {
        public var workspaceId: String
        public var name: String?
        public var asksAllowed: Bool
        public var id: String { workspaceId }
        public var title: String { name ?? workspaceId }
    }

    /// A Slack channel the bot is in.
    public struct Channel: Decodable, Sendable, Equatable, Identifiable {
        public var workspaceId: String
        public var channelId: String
        public var name: String?
        public var isPrivate: Bool
        public var isShared: Bool
        /// Its own Asks configuration, when it has one.
        public var intakeChannelId: String?
        public var id: String { workspaceId + "/" + channelId }
        public var label: String { SlackChannel.label(id: channelId, name: name) }
    }

    public struct ChannelOptions: Decodable, Sendable, Equatable {
        public var emoji: Bool
        public var pings: [SlackAskPing]
        public var customerId: String?
        public var workspaceId: String?
        public var slackChannelId: String?
        public var isPrivate: Bool?

        public static let defaults = ChannelOptions(emoji: true, pings: SlackAskPing.allCases, customerId: nil, workspaceId: nil, slackChannelId: nil, isPrivate: nil)
    }

    public var options: Options
    public var workspaces: [Workspace]
    public var channels: [Channel]
    public var channelOptions: [String: ChannelOptions]
    public var publicChannelId: String

    public static func decode(_ data: Data) throws -> SlackAsksConfig {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(SlackAsksConfig.self, from: data)
    }

    /// One intake channel's Slack options (the defaults until it is configured).
    public func channel(_ intakeId: String) -> ChannelOptions { channelOptions[intakeId] ?? .defaults }

    /// Channels the bot is in that have no configuration of their own.
    public var unconfigured: [Channel] { channels.filter { $0.intakeChannelId == nil } }
}

public enum SlackAsksRules {
    /// "When it leaves triage, is completed or is canceled".
    public static func pingsSummary(_ pings: [SlackAskPing]) -> String {
        let words: [String] = SlackAskPing.allCases.filter { pings.contains($0) }.map {
            switch $0 {
            case .leftTriage: "leaves triage"
            case .completed: "is completed"
            case .canceled: "is canceled"
            }
        }
        switch words.count {
        case 0: return "Never"
        case 1: return "When it \(words[0])"
        default: return "When it " + words.dropLast().joined(separator: ", ") + " or " + words.last!
        }
    }

    public static func workspaceDetail(_ w: SlackAsksConfig.Workspace) -> String {
        w.asksAllowed ? "Takes Asks" : "Needs the Advanced level: only the first Slack workspace takes Asks at Basic."
    }

    public static func channelKind(_ c: SlackAsksConfig.Channel) -> String {
        if c.isShared { return "Shared with another organization" }
        return c.isPrivate ? "Private channel" : "Public channel"
    }

    /// Only a single Slack channel (not "All public Slack channels", not Private Asks) can be
    /// tied to a customer.
    public static func takesCustomer(intakeId: String, config: SlackAsksConfig) -> Bool {
        intakeId != config.publicChannelId && intakeId != IntakeChannel.privateId
    }

    /// Whether a Slack channel's card offers "Create an Ask from every message": only a single
    /// public channel. Private channels never file every message (the server refuses it), and
    /// "All public Slack channels" needs a channel of its own.
    public static func offersEveryMessage(intakeId: String, config: SlackAsksConfig?) -> Bool {
        if intakeId == IntakeChannel.publicSlackId || intakeId == IntakeChannel.privateId { return false }
        return config?.channel(intakeId).isPrivate != true
    }

    /// Turn one ping on or off, keeping the server's order.
    public static func toggle(_ p: SlackAskPing, in list: [SlackAskPing]) -> [SlackAskPing] {
        let on = list.contains(p) ? list.filter { $0 != p } : list + [p]
        return SlackAskPing.allCases.filter { on.contains($0) }
    }
}

public enum SlackAsksAPI {
    public static func config(_ c: ServerConfig, session: URLSession = .shared) async throws -> SlackAsksConfig {
        try SlackAsksConfig.decode(try await Membership.send(c.url, "/api/slack/asks-config", method: "GET", body: nil, token: c.token, session: session))
    }

    /// Change workspace options: `auto_join`, `agent`, `external_actions`, `customer_visibility`, `unfurls`.
    public static func setOptions(_ c: ServerConfig, _ changes: [String: Any], session: URLSession = .shared) async throws -> SlackAsksConfig {
        let body = try JSONSerialization.data(withJSONObject: changes)
        return try SlackAsksConfig.decode(try await Membership.send(c.url, "/api/slack/asks-config", method: "PATCH", body: body, token: c.token, session: session))
    }

    /// A configuration of its own for one Slack channel (Advanced). Returns the intake channel id.
    public static func configure(_ c: ServerConfig, workspace: String, channel: String, session: URLSession = .shared) async throws -> String {
        let body = try JSONSerialization.data(withJSONObject: ["workspace_id": workspace, "channel_id": channel])
        let data = try await Membership.send(c.url, "/api/slack/asks-channels", method: "POST", body: body, token: c.token, session: session)
        struct Out: Decodable { var id: String }
        return try JSONDecoder().decode(Out.self, from: data).id
    }

    /// Change a Slack intake channel's `emoji`, `pings` or `customer_id` (NSNull clears it).
    public static func setChannel(_ c: ServerConfig, _ intakeId: String, _ changes: [String: Any], session: URLSession = .shared) async throws -> SlackAsksConfig {
        let body = try JSONSerialization.data(withJSONObject: changes)
        return try SlackAsksConfig.decode(try await Membership.send(c.url, "/api/slack/asks-channels/\(intakeId)", method: "PATCH", body: body, token: c.token, session: session))
    }

    /// Learn the channels the bot is in from Slack.
    public static func refresh(_ c: ServerConfig, session: URLSession = .shared) async throws -> SlackAsksConfig {
        try SlackAsksConfig.decode(try await Membership.send(c.url, "/api/slack/asks-channels/refresh", method: "POST", body: nil, token: c.token, session: session))
    }
}
