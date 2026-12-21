import Foundation
import Testing
@testable import TangentKit

/// What `GET /api/teams` sends (server chat/teams.rs `status`).
private let teamsServed = """
{"configured":true,"can_manage":true,
 "tenants":[{"tenant_id":"t-contoso","name":"Contoso","connected_by":"u1","connected_by_name":"Ada Admin","connected_at":"2026-12-11T09:00:00.000Z","teams":[{"id":"team-eng","name":"Engineering"}],"chats":0},
            {"tenant_id":"t-fab","name":null,"connected_by":null,"connected_by_name":null,"connected_at":"2026-12-11T10:00:00.000Z","teams":[],"chats":2}],
 "me":{"linked":true,"matched_by_email":false,"tenant_id":"t-contoso","tenant_name":"Contoso","account_id":"aad-ada"},
 "project_channels":[{"id":"pc1","tenant_id":"t-contoso","project_id":"p1","project_name":"Faster search","channel_id":"19:launch","channel_name":"Launch","team_id":"team-eng","team_name":"Engineering","created_by":"u1","created_by_name":"Ada Admin","created_at":"x"}],
 "messaging_endpoint":"http://t/api/teams/messages","redirect_uri":"http://t/api/teams/oauth/callback","app_package_url":"http://t/api/teams/app-package"}
"""

@Test func teamsStatusDecodesWhatTheServerSends() throws {
    let s = try TeamsStatus.decode(Data(teamsServed.utf8))
    #expect(s.tenants.map(\.title) == ["Contoso", "t-fab"])
    #expect(s.tenants[0].detail == "Connected by Ada Admin · App in Engineering")
    #expect(s.tenants[1].detail == "The Tangent app isn't in any team yet")
    #expect(s.summary == "Connected to 2 Microsoft tenants: Contoso, t-fab.")
    #expect(s.me.linked && s.meDetail.hasPrefix("Linked in Contoso"))
    #expect(s.channels(forProject: "p1").map(\.label) == ["Engineering › Launch"])
    #expect(s.channels(forProject: "p2").isEmpty)
}

@Test func teamsSummaryAndAccountCoverEveryState() throws {
    var s = try TeamsStatus.decode(Data(teamsServed.utf8))
    s.tenants.removeLast()
    #expect(s.summary == "Connected to Contoso.")
    s.tenants = []
    #expect(s.summary == "Not connected.")
    s.configured = false
    #expect(s.summary.hasPrefix("This server has no Microsoft Teams app yet."))
    s.me = .init(linked: false, matchedByEmail: true)
    #expect(s.meDetail.hasPrefix("Teams knows your email, but the bot acts as you only once"))
    s.me = .init(linked: false)
    #expect(s.meDetail.hasPrefix("Connect your Microsoft account"))
}

@Test func discordStatusDecodesAndSummarises() throws {
    let json = """
    {"configured":true,"can_manage":true,"guilds":[{"guild_id":"120","name":"Tangent Community","enabled_by":"u1","enabled_by_name":"Ada Admin","enabled_at":"x"}],
     "me":{"linked":true,"discord_user_id":"170","username":"ada"},"interactions_url":"http://t/api/discord/interactions","redirect_uri":"http://t/api/discord/oauth/callback"}
    """
    var s = try DiscordStatus.decode(Data(json.utf8))
    #expect(s.summary == "Enabled in Tangent Community.")
    #expect(s.meDetail.hasPrefix("Linked as ada."))
    s.guilds = []
    #expect(s.summary == "Not enabled in any Discord server.")
    s.me = .init(linked: false)
    #expect(s.meDetail.hasPrefix("Everyone links their own Discord account"))
}

@Test func discordMessageLinksAreRecognised() {
    #expect(DiscordMessageLink.parse("https://discord.com/channels/12/34/56")?.message == "56")
    #expect(DiscordMessageLink.parse(" https://ptb.discord.com/channels/@me/34/56 ")?.server == "@me")
    #expect(DiscordMessageLink.parse("https://discord.com/channels/12/34") == nil)
    #expect(DiscordMessageLink.parse("https://discord.gg/abc") == nil)
    #expect(DiscordMessageLink.parse("https://discord.com.evil.io/channels/1/2/3") == nil)
    #expect(LinkSource.name("teams") == "Microsoft Teams")
}

@Test func teamsAndDiscordMessageLinksNameTheProductNotTheRawId() throws {
    let discord = try #require(Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "link", "source": "discord", "external_id": "140/150",
                                                "url": "https://discord.com/channels/120/140/150", "title": "Discord message from Jo",
                                                "subtitle": "#bug-reports · Export does nothing", "metadata": ["channel": "140", "message": "150"]]))
    #expect(discord.externalLinkLine(detail: "#bug-reports · Export does nothing") == "Discord · #bug-reports · Export does nothing")
    let teams = try #require(Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "link", "source": "teams", "external_id": "19:launch@thread.tacv2/7003",
                                              "url": "https://teams.microsoft.com/l/message/x/7003", "metadata": ["conversation": "19:launch@thread.tacv2;messageid=7003"]]))
    #expect(teams.externalLinkLine(detail: "#Launch") == "Microsoft Teams · #Launch")
    // A Discord address pasted as a plain link (no message metadata) reads as before.
    let plain = try #require(Attachment(row: ["id": "a3", "issue_id": "i1", "kind": "link", "source": "discord", "url": "https://discord.com/channels/1/2/3"]))
    #expect(plain.externalLinkLine(detail: nil) == "Discord")
}

// Wave 30 fix pass (INT-26): Teams in a project's notification bell, next to Slack's channels.
@Test func teamsBellListsAProjectsChannelsAndWhatCanBeAdded() throws {
    var s = try TeamsStatus.decode(Data(teamsServed.utf8))
    let mine = [TeamsChannel(teamId: "team-eng", teamName: "Engineering", channelId: "19:launch", channelName: "Launch", membership: "standard"),
                TeamsChannel(teamId: "team-eng", teamName: "Engineering", channelId: "19:general", channelName: "General", membership: "standard")]
    let b = s.bell(project: "p1", myChannels: mine)
    #expect(b.connected.map(\.label) == ["Engineering › Launch"])
    #expect(b.addable.map(\.label) == ["Engineering › General"])
    #expect(b.note == nil)
    s.me = .init(linked: false)
    #expect(s.bell(project: "p1", myChannels: []).note == "Connect your Microsoft account to pick a channel")
    s.tenants = []
    #expect(s.bell(project: "p1", myChannels: []).note == "Connect Microsoft Teams in Settings…")
    s.canManage = false
    #expect(s.bell(project: "p1", myChannels: []).note == nil)
}
