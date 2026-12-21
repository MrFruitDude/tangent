import Foundation

// MARK: Microsoft Teams (INT-23 … INT-27, server chat/teams.rs)

/// Settings › Integrations › Microsoft Teams (`GET /api/teams`): the connected Microsoft
/// tenants and the teams the app is installed in, your own Microsoft account, and project
/// channels.
public struct TeamsStatus: Decodable, Sendable, Equatable {
    public struct Tenant: Decodable, Sendable, Equatable, Identifiable {
        public struct Team: Decodable, Sendable, Equatable {
            public var id: String
            public var name: String?
        }
        public var tenantId: String
        public var name: String?
        public var connectedBy: String?
        public var connectedByName: String?
        public var connectedAt: String?
        /// Teams the app is installed in (learned from Teams).
        public var teams: [Team]
        /// Group and personal chats the app is in.
        public var chats: Int
        public var id: String { tenantId }

        /// The tenant's name, else its id.
        public var title: String { name ?? tenantId }

        /// "Connected by Ada Admin · app in Engineering, Design"
        public var detail: String {
            var parts: [String] = []
            if let by = connectedByName { parts.append("Connected by \(by)") }
            if teams.isEmpty {
                parts.append("The Tangent app isn't in any team yet")
            } else {
                parts.append("App in \(teams.map { $0.name ?? $0.id }.joined(separator: ", "))")
            }
            return parts.joined(separator: " · ")
        }
    }

    public struct Me: Decodable, Sendable, Equatable {
        public var linked: Bool
        /// Known only by a matching email: the bot files as itself, naming you, and won't answer
        /// questions until you connect your account (wave 30 fix).
        public var matchedByEmail: Bool?
        public var tenantId: String?
        public var tenantName: String?
        public var accountId: String?
    }

    public var configured: Bool
    public var canManage: Bool
    public var tenants: [Tenant]
    public var me: Me
    public var projectChannels: [TeamsProjectChannel]
    public var messagingEndpoint: String
    public var redirectUri: String
    public var appPackageUrl: String

    public static func decode(_ data: Data) throws -> TeamsStatus {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(TeamsStatus.self, from: data)
    }

    /// One line for the section header.
    public var summary: String {
        if !configured { return "This server has no Microsoft Teams app yet. Its operator registers one in Microsoft Entra and sets TANGENT_TEAMS_APP_ID and TANGENT_TEAMS_APP_PASSWORD." }
        switch tenants.count {
        case 0: return "Not connected."
        case 1: return "Connected to \(tenants[0].title)."
        default: return "Connected to \(tenants.count) Microsoft tenants: \(tenants.map(\.title).joined(separator: ", "))."
        }
    }

    /// The text under "Your Microsoft account".
    public var meDetail: String {
        if me.linked { return "Linked in \(me.tenantName ?? me.tenantId ?? "your tenant"). The Tangent bot knows you and acts as you." }
        if me.matchedByEmail == true { return "Teams knows your email, but the bot acts as you only once you connect your account. Until then it files as itself, naming you, and doesn't answer your questions." }
        return "Connect your Microsoft account so the Tangent bot in Teams recognises you and acts as you. Needed when your Microsoft email differs from your Tangent email."
    }

    /// Channels a project posts its updates to.
    public func channels(forProject id: String) -> [TeamsProjectChannel] {
        projectChannels.filter { $0.projectId == id }
    }

    /// The Teams part of a project's notification bell (INT-26): the channels it posts to, the
    /// channels I could add (mine, not yet connected), and what to say when I can't add one.
    public func bell(project id: String, myChannels: [TeamsChannel]) -> (connected: [TeamsProjectChannel], addable: [TeamsChannel], note: String?) {
        let connected = channels(forProject: id)
        let taken = Set(connected.map(\.channelId))
        let addable = myChannels.filter { !taken.contains($0.channelId) }
        let note: String? = tenants.isEmpty ? (canManage ? "Connect Microsoft Teams in Settings…" : nil)
            : !me.linked ? "Connect your Microsoft account to pick a channel"
            : addable.isEmpty ? "No more channels to pick" : nil
        return (connected, addable, note)
    }
}

/// A Teams channel a project is connected to: new project updates are posted there and the bot
/// knows the project in that channel.
public struct TeamsProjectChannel: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var tenantId: String
    public var projectId: String
    public var projectName: String?
    public var channelId: String
    public var channelName: String?
    public var teamId: String?
    public var teamName: String?
    public var createdByName: String?

    /// "Engineering › Launch"
    public var label: String {
        let channel = channelName ?? channelId
        return teamName.map { "\($0) › \(channel)" } ?? channel
    }
}

/// A channel of a team I belong to (`GET /api/teams/channels`).
public struct TeamsChannel: Decodable, Sendable, Equatable, Identifiable {
    public var teamId: String
    public var teamName: String?
    public var channelId: String
    public var channelName: String?
    public var membership: String
    public var id: String { channelId }
    public var label: String { "\(teamName ?? teamId) › \(channelName ?? channelId)" }
}

// MARK: Discord (INT-73 … INT-76, server chat/discord.rs)

/// Settings › Integrations › Discord (`GET /api/discord`).
public struct DiscordStatus: Decodable, Sendable, Equatable {
    public struct Guild: Decodable, Sendable, Equatable, Identifiable {
        public var guildId: String
        public var name: String?
        public var enabledByName: String?
        public var enabledAt: String?
        public var id: String { guildId }
        public var title: String { name ?? guildId }
    }

    public struct Me: Decodable, Sendable, Equatable {
        public var linked: Bool
        public var discordUserId: String?
        public var username: String?
    }

    public var configured: Bool
    public var canManage: Bool
    public var guilds: [Guild]
    public var me: Me
    public var interactionsUrl: String
    public var redirectUri: String

    public static func decode(_ data: Data) throws -> DiscordStatus {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(DiscordStatus.self, from: data)
    }

    public var summary: String {
        if !configured { return "This server has no Discord application yet. Its operator creates one and sets TANGENT_DISCORD_APPLICATION_ID, TANGENT_DISCORD_PUBLIC_KEY, TANGENT_DISCORD_BOT_TOKEN and TANGENT_DISCORD_CLIENT_SECRET." }
        if guilds.isEmpty { return "Not enabled in any Discord server." }
        return "Enabled in \(guilds.map(\.title).joined(separator: ", "))."
    }

    public var meDetail: String {
        if me.linked { return "Linked as \(me.username ?? "your Discord account"). /tangent commands run as you, with what you can see." }
        return "Everyone links their own Discord account before using /tangent issue, /tangent search and /tangent wrap."
    }
}

/// A Discord message address (`https://discord.com/channels/<server>/<channel>/<message>`), as
/// "Link Discord message…" accepts it. The server checks it again.
public enum DiscordMessageLink {
    public static func parse(_ text: String) -> (server: String, channel: String, message: String)? {
        guard let url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines)), let host = url.host?.lowercased(),
              ["discord.com", "discordapp.com", "ptb.discord.com", "canary.discord.com", "ptb.discordapp.com", "canary.discordapp.com"].contains(host)
        else { return nil }
        let parts = url.path.split(separator: "/").map(String.init)
        guard parts.count == 4, parts[0] == "channels" else { return nil }
        let digits = { (s: String) in !s.isEmpty && s.allSatisfy(\.isNumber) }
        guard digits(parts[1]) || parts[1] == "@me", digits(parts[2]), digits(parts[3]) else { return nil }
        return (parts[1], parts[2], parts[3])
    }
}

/// What the server answers when a Discord message is linked.
public struct DiscordLinkResult: Decodable, Sendable, Equatable {
    public var id: String
    public var created: Bool
    public var title: String?
    public var subtitle: String?
}

// MARK: Calls

extension SyncEngine {
    private func chatCall(_ path: String, method: String = "GET", json: [String: Any]? = nil) async throws -> Data {
        let body = try json.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: body) else { throw SyncError.badResponse(0) }
        return try await send(req)
    }

    private func pageURL(_ data: Data) throws -> URL {
        struct R: Decodable { var url: String }
        guard let u = URL(string: try JSONDecoder().decode(R.self, from: data).url) else { throw SyncError.badResponse(0) }
        return u
    }

    public func teamsStatus() async throws -> TeamsStatus { try TeamsStatus.decode(try await chatCall("/api/teams")) }
    /// Microsoft's admin consent page that connects a tenant (another one when one is connected).
    public func teamsConnectTenantURL() async throws -> URL { try pageURL(try await chatCall("/api/teams/install", method: "POST")) }
    public func teamsDisconnect(tenant: String) async throws {
        _ = try await chatCall("/api/teams/install?tenant_id=\(tenant.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? tenant)", method: "DELETE")
    }
    /// Microsoft's sign-in page that links my own account.
    public func teamsConnectMeURL() async throws -> URL { try pageURL(try await chatCall("/api/teams/connect", method: "POST")) }
    public func teamsUnlinkMe() async throws { _ = try await chatCall("/api/teams/me", method: "DELETE") }
    public func teamsChannels() async throws -> [TeamsChannel] {
        struct R: Decodable { var channels: [TeamsChannel] }
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(R.self, from: try await chatCall("/api/teams/channels")).channels
    }
    public func teamsConnectProject(_ projectId: String, channel: String) async throws {
        _ = try await chatCall("/api/teams/project-channels", method: "POST", json: ["project_id": projectId, "channel_id": channel])
    }
    public func teamsDisconnectProjectChannel(_ id: String) async throws { _ = try await chatCall("/api/teams/project-channels/\(id)", method: "DELETE") }

    /// The Teams app package (a zip an admin uploads in the Teams admin center), fetched with this
    /// session's token: a browser has none and gets 401 (INT-23).
    public func teamsAppPackage() async throws -> Data { try await chatCall("/api/teams/app-package") }

    public func discordStatus() async throws -> DiscordStatus { try DiscordStatus.decode(try await chatCall("/api/discord")) }
    /// Discord's page that adds the bot to a server.
    public func discordEnableURL() async throws -> URL { try pageURL(try await chatCall("/api/discord/install", method: "POST")) }
    public func discordDisable(guild: String) async throws { _ = try await chatCall("/api/discord/install?guild_id=\(guild)", method: "DELETE") }
    public func discordConnectMeURL() async throws -> URL { try pageURL(try await chatCall("/api/discord/connect", method: "POST")) }
    public func discordUnlinkMe() async throws { _ = try await chatCall("/api/discord/me", method: "DELETE") }
    /// Attach a Discord message to an issue (INT-76).
    public func discordLinkMessage(issueId: String, url: String) async throws -> DiscordLinkResult {
        try JSONDecoder().decode(DiscordLinkResult.self, from: try await chatCall("/api/discord/link-message", method: "POST", json: ["issue_id": issueId, "url": url]))
    }
}
