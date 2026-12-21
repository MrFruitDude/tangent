import Foundation
import Testing
@testable import TangentKit

// INT-01, INT-13, INT-14, INT-15, INT-18, DIR-171: what Settings › Integrations › Slack and the
// channel route menus read from `GET /api/slack` (shape from server/src/chat/slack.rs `status`).

private let served = """
{
  "configured": {"install": true, "signing": true},
  "can_manage": true,
  "urls": {"events": "http://t.test/api/slack/events", "interactions": "http://t.test/api/slack/interactions", "redirect": "http://t.test/api/slack/oauth/callback"},
  "bot_scopes": ["chat:write", "links:write"],
  "install": {"workspace_id": "T0ACME", "workspace_name": "Acme", "bot_user_id": "U0BOT", "scopes": ["chat:write"],
              "missing_scopes": ["links:write"], "needs_reauthorize": true, "unfurls": true, "installed_by": "Ada Admin",
              "installed_at": "2026-12-08T10:00:00Z", "status": "active", "last_error": null},
  "me": {"linked": true, "external_user_id": "U0ADA", "dm": false, "confirmed": true},
  "subscriptions": [
    {"id": "s1", "workspace_id": "T0ACME", "target_kind": "team", "target_id": "team-1", "target_name": "Tangent", "channel_id": "C0ENG", "channel_name": "eng",
     "events": ["issue_created", "issue_status", "issue_comment", "project_update"], "created_at": "2026-12-08T10:00:00Z"},
    {"id": "s2", "workspace_id": "T0ACME", "target_kind": "project", "target_id": "p1", "target_name": "Mobile launch", "channel_id": "C0LAUNCH", "channel_name": null,
     "events": ["project_update", "issue_created"], "created_at": "2026-12-08T10:00:00Z"}
  ],
  "asks": [{"channel_id": "C0HELP", "channel_name": "help-desk", "team_id": "team-1", "team_key": "TNG", "team_name": "Tangent"}]
}
"""

@Test func slackStatusDecodesWhatTheServerSends() throws {
    let s = try SlackStatus.decode(Data(served.utf8))
    #expect(s.install?.workspaceName == "Acme")
    #expect(s.install?.needsReauthorize == true)
    #expect(s.me.linked && !s.me.dm)
    #expect(s.asks.first?.channelLabel == "#help-desk")
    #expect(s.asks.first?.teamKey == "TNG")
    #expect(s.routes(.team, "team-1").map(\.channelLabel) == ["#eng"])
    #expect(s.routes(.project, "p1").first?.channelLabel == "#C0LAUNCH", "a channel without a name shows its id")
    #expect(s.routes(.initiative, "p1").isEmpty)
    #expect(s.summary == "Connected to Acme. Slack needs new permissions: reauthorize to grant links:write.")
}

@Test func slackSummaryCoversEveryState() throws {
    var s = try SlackStatus.decode(Data(served.utf8))
    s.install?.needsReauthorize = false
    #expect(s.summary == "Connected to Acme by Ada Admin.")
    s.install?.status = "error"
    s.install?.lastError = "HTTP 401: invalid_auth"
    #expect(s.summary == "Connected to Acme, but Slack is failing: HTTP 401: invalid_auth")
    s.install = nil
    #expect(s.summary == "Not connected.")
    s.configured.signing = false
    #expect(s.summary.hasPrefix("This server has no Slack app yet."))
}

@Test func slackRouteEventsAreOrderedAndSummarised() throws {
    let s = try SlackStatus.decode(Data(served.utf8))
    let team = try #require(s.routes(.team, "team-1").first)
    #expect(team.eventsSummary == "Everything")
    let project = try #require(s.routes(.project, "p1").first)
    #expect(project.eventsSummary == "New issues, Project updates", "menu order, not stored order")
    #expect(SlackRoute.toggled(project.events, "issue_comment", kind: .project) == ["issue_created", "issue_comment", "project_update"])
    #expect(SlackRoute.toggled(project.events, "issue_created", kind: .project) == ["project_update"])
    #expect(SlackRoute.events(for: .initiative).map(\.id) == ["initiative_update", "initiative_status", "project_added"])
}

@Test func linkCardDecodes() throws {
    let json = #"{"kind":"issue","url":"http://t.test/issue/TNG-1","title":"TNG-1 Login fails","summary":"On Safari.","fields":[{"label":"Status","value":"Todo"}]}"#
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let c = try d.decode(LinkCard.self, from: Data(json.utf8))
    #expect(c.title == "TNG-1 Login fails" && c.fields.first?.value == "Todo")
}
