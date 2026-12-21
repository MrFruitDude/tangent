import Foundation
import Testing
@testable import TangentKit

// Wave 17's Mac defects: what a share recipient is offered, pinning
// team views when the team keeps them with owners, the Asks per-channel auto-create switch, and
// the open issue's breadcrumb.

/// SEC is private and shares SEC-1 (and its sub-issue SEC-2) with Mia, who is a member of OPS.
/// TNG keeps pinned views with its owners (Tom); Max is a plain member.
@MainActor
private func fixture(me: String) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    let none: JSON = ["match": "all", "conditions": []]
    ws.replaceAll(entities: [
        "users": [
            ["id": "mia", "name": "Mia", "role": "member", "active": true, "kind": "person"],
            ["id": "max", "name": "Max", "role": "member", "active": true, "kind": "person"],
            ["id": "tom", "name": "Tom", "role": "member", "active": true, "kind": "person"],
            ["id": "ada", "name": "Ada Admin", "role": "admin", "active": true, "kind": "person"],
        ],
        "teams": [
            ["id": "sec", "key": "SEC", "name": "Security", "shared_only": true],
            ["id": "ops", "key": "OPS", "name": "People Ops"],
            ["id": "tng", "key": "TNG", "name": "Tangent Core", "view_management": "owners"],
        ],
        "team_members": [
            ["id": "m1", "team_id": "ops", "user_id": "mia", "role": "member"],
            ["id": "m2", "team_id": "tng", "user_id": "tom", "role": "owner"],
            ["id": "m3", "team_id": "tng", "user_id": "max", "role": "member"],
        ],
        "issues": [
            ["id": "p", "team_id": "sec", "number": 1, "state_id": "s", "title": "Patch the leak", "shared_only": true],
            ["id": "c", "team_id": "sec", "number": 2, "state_id": "s", "title": "Rotate keys", "parent_id": "p", "shared_only": true],
            ["id": "o", "team_id": "ops", "number": 1, "state_id": "s", "title": "Onboarding"],
        ],
        "views": [
            ["id": "v", "name": "Bugs", "kind": "issues", "team_id": "tng", "shared": false, "owner_id": "max", "filters": none, "display": [:]],
        ],
    ], seq: 1)
    return ws
}

// 1. Someone who reaches an issue only through a share is offered no action the server refuses.
@MainActor @Test func shareRecipientsAreOfferedNoStructuralActions() throws {
    let mia = try fixture(me: "mia")
    #expect(!IssueSharingRules.mayRestructure(mia, ["p"]), "Add sub-issue, Add existing, Relations +, Move to team on a shared issue")
    #expect(!IssueSharingRules.mayRestructure(mia, ["c"]), "a sub-issue reached through its shared parent")
    #expect(!IssueSharingRules.mayRestructure(mia, ["o", "p"]), "a selection that includes a shared issue")
    #expect(IssueSharingRules.mayRestructure(mia, ["o"]), "her own team's issue keeps every action")
    #expect(IssueSharingRules.recipientFields.isSuperset(of: ["title", "state_id", "label_ids"]))
    #expect(!IssueSharingRules.recipientFields.contains("team_id") && !IssueSharingRules.recipientFields.contains("parent_id"))
}

// 2. Pinning a team view is locked on the client when the team keeps views with owners.
@MainActor @Test func pinningTeamViewsFollowsTheTeamsViewSetting() throws {
    let max = try fixture(me: "max")
    let v = try #require(max.views["v"])
    max.setTeamTab("v", true)
    #expect(max.store.outbox().isEmpty, "a member's pin is not sent when only owners pin")
    #expect(!max.mayManageTeamView(v))
    #expect(max.teamViewLock(v)?.contains("Tangent Core's owners") == true)
    let tom = try fixture(me: "tom")
    #expect(tom.mayManageTeamView(v) && tom.teamViewLock(v) == nil)
    tom.setTeamTab("v", true)
    #expect(tom.store.outbox().count == 1, "an owner pins")
    let ada = try fixture(me: "ada")
    #expect(ada.mayManageTeamView(v), "admins count as owners")
}

/// One Slack channel and one HTTP channel, with the given level and workspace switch.
@MainActor
private func asksFixture(level: String, everyMessage: Bool, channelOn: Bool = false) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "ada"
    ws.replaceAll(entities: [
        "users": [["id": "ada", "name": "Ada Admin", "role": "admin", "active": true, "kind": "person"]],
        "asks_settings": [["id": "asks", "enabled": true, "level": .string(level), "web_forms": false, "slack_advanced": .bool(everyMessage)]],
        "intake_channels": [
            ["id": "help", "name": "#it-help", "kind": "slack", "teams": [], "allow_no_template": true, "auto_create": .bool(channelOn), "created_at": "1"],
            ["id": "api", "name": "Status page", "kind": "api", "teams": [], "allow_no_template": true, "auto_create": false, "created_at": "2"],
        ],
    ], seq: 1)
    return ws
}

// 3. Each Slack channel turns "every message becomes an Ask" on for itself; the workspace switch
// only makes it possible.
@MainActor @Test func asksAutoCreateIsPerChannelBehindTheWorkspaceSwitch() throws {
    let on = try asksFixture(level: "advanced", everyMessage: true)
    let help = try #require(on.intakeChannel("help")), api = try #require(on.intakeChannel("api"))
    #expect(AsksRules.autoCreate(help, settings: on.asksSettings) == .available)
    #expect(AsksRules.autoCreate(api, settings: on.asksSettings) == .slackOnly)
    #expect(!AsksRules.autoCreates(help, settings: on.asksSettings), "the workspace switch alone creates nothing")
    #expect(on.setAskAutoCreate("help", true))
    #expect(on.store.outbox().last?.data["auto_create"] == .bool(true))
    #expect(!on.setAskAutoCreate("api", true), "not offered for an HTTP channel")

    let basic = try asksFixture(level: "basic", everyMessage: false)
    #expect(AsksRules.autoCreate(try #require(basic.intakeChannel("help")), settings: basic.asksSettings) == .needsAdvanced)
    #expect(!basic.setAskAutoCreate("help", true) && basic.store.outbox().isEmpty)

    let paused = try asksFixture(level: "advanced", everyMessage: false, channelOn: true)
    let ch = try #require(paused.intakeChannel("help"))
    #expect(AsksRules.autoCreate(ch, settings: paused.asksSettings) == .needsWorkspaceSwitch)
    #expect(!AsksRules.autoCreates(ch, settings: paused.asksSettings))
    #expect(AsksRules.autoCreateDetail(ch, settings: paused.asksSettings).contains("paused"))
    #expect(AsksRules.workspaceAutoCreateDetail(paused).contains("#it-help"))
    #expect(paused.setAskAutoCreate("help", false), "turning it off is always allowed")
}

// 5. An open issue's breadcrumb is its own team, then the page only when that page is the same
// team's.
@Test func issueBreadcrumbFollowsTheIssuesTeam() {
    typealias T = HeaderCrumbs.IssueTrail
    // Settings › Asks, then TNG-16: "Tangent Core › TNG-16", not "Asks › TNG-16".
    #expect(HeaderCrumbs.issueTrail(issueTeamId: "tng", teamName: "Tangent Core", pageTeamId: nil, pageTitle: "Asks") == T(teamId: "tng", page: nil))
    // Apple Apps › Issues, then TNG-16.
    #expect(HeaderCrumbs.issueTrail(issueTeamId: "tng", teamName: "Tangent Core", pageTeamId: "app", pageTitle: "Issues") == T(teamId: "tng", page: nil))
    // Tangent Core › Triage, then PPL-1.
    #expect(HeaderCrumbs.issueTrail(issueTeamId: "ppl", teamName: "People Ops", pageTeamId: "tng", pageTitle: "Triage") == T(teamId: "ppl", page: nil))
    // The team's own home, then SEC-2: no "Security › Security".
    #expect(HeaderCrumbs.issueTrail(issueTeamId: "sec", teamName: "Security", pageTeamId: "sec", pageTitle: "Security") == T(teamId: "sec", page: nil))
    // The same team's triage keeps its page.
    #expect(HeaderCrumbs.issueTrail(issueTeamId: "tng", teamName: "Tangent Core", pageTeamId: "tng", pageTitle: "Triage") == T(teamId: "tng", page: "Triage"))
}

// 6. Security settings are split: my passkeys, sessions and logging out under Account ›
// Security & access; the workspace's IP restrictions on the admins' Security page.
@Test func securitySettingsSplitAccountFromWorkspace() {
    #expect(SecurityPages.account(ended: false) == [.passkeys, .sessions, .logOut], "no IP restrictions on my own page, even for admins")
    #expect(SecurityPages.account(ended: true) == [.sessions, .logOut], "an ended session offers only Log out")
    #expect(SecurityPages.workspace(isAdmin: true) == [.authentication, .ipRestrictions])
    #expect(SecurityPages.workspace(isAdmin: false).isEmpty)
    #expect(SecuritySection.ipRestrictions.title == "IP restrictions" && SecuritySection.logOut.title == "Log out")
}

// 4. Asks intake tokens: several named tokens per channel, listed without secrets, minted with a
// name and "vouches for requesters" and shown once, revoked one at a time.
@Test func asksTokensAreNamedListedAndRevokedOneAtATime() async throws {
    let host = "asks-tokens.test"
    let session = StubServer.session(host: host, [
        .init(status: 200, body: #"{"tokens":[{"id":"k2","name":"Slack app","vouches_for_requesters":true,"created_by":"ada","created_at":"2026-12-10T09:00:00.000Z","last_used_at":null},{"id":"k1","name":"Status page","vouches_for_requesters":false,"created_by":null,"created_at":"2026-12-09T09:00:00.000Z","last_used_at":"2026-12-10T08:00:00.000Z"}]}"#),
        .init(status: 201, body: #"{"id":"k3","name":"Email gateway","vouches_for_requesters":false,"created_by":"ada","created_at":"2026-12-10T10:00:00.000Z","last_used_at":null,"token":"tangent_ask_abc","url":"http://asks-tokens.test/api/asks/tangent_ask_abc","channel_id":"ch"}"#),
        .init(status: 204, body: ""),
    ])
    let c = ServerConfig(url: URL(string: "http://\(host)")!, token: "t")
    let list = try await AsksAPI.tokens(c, channel: "ch", session: session)
    #expect(list.map(\.name) == ["Slack app", "Status page"] && list[0].vouchesForRequesters && list[0].secret == nil)
    #expect(AsksRules.tokenDetail(list[1], creator: nil, now: Dates.parse("2026-12-10T10:00:00.000Z")!).contains("Last used"))
    let made = try await AsksAPI.createToken(c, channel: "ch", name: "Email gateway", vouches: false, session: session)
    #expect(made.secret == "tangent_ask_abc" && made.url?.hasSuffix("/api/asks/tangent_ask_abc") == true)
    try await AsksAPI.revokeToken(c, channel: "ch", token: "k1", session: session)
    let sent = StubServer.requests(host)
    #expect(sent.map(\.method) == ["GET", "POST", "DELETE"])
    #expect(sent.map(\.path) == ["/api/asks/channels/ch/tokens", "/api/asks/channels/ch/tokens", "/api/asks/channels/ch/tokens/k1"])
    #expect(sent[1].body == ["name": "Email gateway", "vouches_for_requesters": false])
}

// 3b. Teams without triage can be connected to a channel; their Asks start in the team's default
// status (the Asks session's server change).
@MainActor @Test func asksChannelsConnectTeamsWithoutTriage() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "ada"
    ws.replaceAll(entities: [
        "users": [["id": "ada", "name": "Ada Admin", "role": "admin", "active": true, "kind": "person"]],
        "teams": [["id": "tng", "key": "TNG", "name": "Tangent Core", "triage_enabled": true],
                  ["id": "ops", "key": "OPS", "name": "Ops", "triage_enabled": false]],
        "intake_channels": [["id": "help", "name": "#it-help", "kind": "slack", "teams": [], "allow_no_template": true, "created_at": "1"]],
    ], seq: 1)
    let help = try #require(ws.intakeChannel("help"))
    #expect(AsksRules.connectableTeams(help, in: ws).map(\.id) == ["ops", "tng"])
    #expect(AsksRules.connectProblem(help, team: try #require(ws.teams["ops"]), in: ws) == nil)
}
