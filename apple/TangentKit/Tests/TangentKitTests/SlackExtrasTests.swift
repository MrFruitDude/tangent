import Foundation
import Testing
@testable import TangentKit

// INT-04, INT-05, INT-06, INT-08, INT-16, INT-17, INT-20: the workspace-wide Slack settings and
// view routes as `GET /api/slack` sends them (server/src/chat/extras.rs `settings_json`).

private let served = """
{
  "configured": {"install": true, "signing": true},
  "can_manage": true,
  "urls": {"events": "http://t.test/api/slack/events", "interactions": "http://t.test/api/slack/interactions", "redirect": "http://t.test/api/slack/oauth/callback"},
  "bot_scopes": ["chat:write", "channels:manage", "bookmarks:write"],
  "install": null,
  "installs": [
    {"workspace_id": "T0ACME", "workspace_name": "Acme", "scopes": [], "missing_scopes": [], "needs_reauthorize": false, "unfurls": true, "me": {"linked": true, "dm": false}},
    {"workspace_id": "T0BETA", "workspace_name": "Beta", "scopes": [], "missing_scopes": [], "needs_reauthorize": false, "unfurls": false, "me": {"linked": false, "dm": false}}
  ],
  "me": {"linked": true, "dm": false},
  "subscriptions": [
    {"id": "s1", "workspace_id": "T0ACME", "target_kind": "view", "target_id": "v1", "target_name": "Urgent bugs", "channel_id": "C0ENG", "channel_name": "eng",
     "events": ["view_closed", "view_entered"], "created_at": "2026-12-11T10:00:00Z"}
  ],
  "asks": [],
  "settings": {"agent_guidance": "Bugs go to Triage.", "workflow_mentions": true, "issue_id_links": true, "project_channels": false,
               "templates": [{"id": "t1", "name": "Bug report", "team_id": null}, {"id": "t2", "name": "Incident", "team_id": "ops"}],
               "max_templates": 10, "mcp_url": "http://t.test/mcp"}
}
"""

@Test func slackSettingsDecode() throws {
    let s = try SlackStatus.decode(Data(served.utf8))
    let x = try #require(s.settings)
    #expect(x.agentGuidance == "Bugs go to Triage.")
    #expect(x.workflowMentions && x.issueIdLinks && !x.projectChannels)
    #expect(x.mcpUrl == "http://t.test/mcp")
    #expect(x.templates.map(\.name) == ["Bug report", "Incident"])
    #expect(x.templates[1].teamId == "ops")
    #expect(x.templatesSummary == "Bug report, Incident · 2 of 10")
    #expect(s.allInstalls.map(\.workspaceId) == ["T0ACME", "T0BETA"])
}

@Test func slackTemplateListTogglesAndStopsAtTheLimit() throws {
    var x = try #require(try SlackStatus.decode(Data(served.utf8)).settings)
    #expect(x.templateIds(toggling: "t3") == ["t1", "t2", "t3"])
    #expect(x.templateIds(toggling: "t1") == ["t2"])
    #expect(x.canAddTemplate)
    x.templates = (0..<10).map { .init(id: "t\($0)", name: "T\($0)", teamId: nil) }
    #expect(!x.canAddTemplate)
}

@Test func viewRoutesHaveTheirOwnEvents() throws {
    let s = try SlackStatus.decode(Data(served.utf8))
    let r = try #require(s.routes(.view, "v1").first)
    #expect(r.eventsSummary == "Everything")
    #expect(SlackRoute.events(for: .view).map(\.title) == ["Issues added", "Completed or canceled"])
    #expect(SlackRoute.toggled(r.events, "view_closed", kind: .view) == ["view_entered"])
}

@Test func projectViewRoutesKeepProjectEventsWhenEdited() throws {
    let s = try SlackStatus.decode(Data(served.utf8))
    var route = try #require(s.routes(.view, "v1").first)
    route.events = SlackRoute.events(for: .view, projectView: true).map(\.id)
    #expect(route.events == ["project_view_entered", "project_view_changed"])
    #expect(route.eventsSummary == "Everything")
    route.events = SlackRoute.toggled(route.events, "project_view_entered", kind: .view)
    #expect(route.eventsSummary == "Projects changed")
    #expect(route.availableEvents.map(\.title) == ["Projects added", "Projects changed"])
    #expect(SlackRoute.toggled(route.events, "project_view_changed", kind: .view).isEmpty)
}

@Test func slackSettingRequestsCarryOneKey() {
    let r = SlackRequest.setting("templates", .array([.string("t1")]))
    #expect(r.path == "/api/slack/settings" && r.method == "PATCH")
    #expect(r.body == ["templates": .array([.string("t1")])])
}
