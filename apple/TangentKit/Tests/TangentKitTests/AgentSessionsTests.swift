import Foundation
import Testing
@testable import TangentKit

/// Maya, the agent "Coder" (reaches ENG only), an issue delegated to it, and a session with a
/// plan, an ephemeral thought, an action and an open option picker, as the server syncs them.
@MainActor
private func agentFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
            ["id": "bot", "name": "Coder", "kind": "system", "role": "member", "active": true, "agent": ["teams": ["eng"], "client_id": "c1"]],
            ["id": "gh", "name": "GitHub", "kind": "system", "role": "member", "active": true],
            ["id": "all", "name": "Reviewer", "kind": "system", "role": "member", "active": true, "agent": ["teams": .null]],
        ],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"], ["id": "ops", "key": "OPS", "name": "Operations"]],
        "workflow_states": [["id": "s1", "team_id": "eng", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "eng", "number": 1, "title": "Resume after sleep", "state_id": "s1", "assignee_id": "u1", "delegate_id": "bot", "created_at": "2026-12-08T10:00:00.000Z"],
            ["id": "i2", "team_id": "eng", "number": 2, "title": "Other", "state_id": "s1", "created_at": "2026-12-08T10:00:00.000Z"],
        ],
        "agent_sessions": [
            ["id": "se1", "app_user_id": "bot", "issue_id": "i1", "team_id": "eng", "comment_id": "c9", "source": "delegation", "status": "awaitingInput",
             "summary": "Fix resume", "created_at": "2026-12-08T10:01:00.000Z", "updated_at": "2026-12-08T10:05:00.000Z",
             "plan": ["entries": [["content": "Reproduce", "status": "completed"], ["content": "Patch", "status": "inProgress"], ["content": "Old idea", "status": "canceled"], ["content": "Test", "status": "pending"]], "updatedAt": "2026-12-08T10:03:00.000Z"],
             "external_links": [["label": "Coder run", "url": "https://coder.example/runs/1"]]],
            ["id": "se2", "app_user_id": "bot", "issue_id": "i1", "source": "mention", "status": "complete", "dismissed_at": "2026-12-08T11:00:00.000Z", "created_at": "2026-12-08T09:00:00.000Z"],
        ],
        "agent_activities": [
            ["id": "a1", "session_id": "se1", "user_id": "bot", "type": "thought", "body": "Reading the code", "ephemeral": true, "created_at": "2026-12-08T10:02:00.000Z"],
            ["id": "a2", "session_id": "se1", "user_id": "bot", "type": "action", "action": "Searched", "parameter": "resume_token", "result": "3 files", "ephemeral": false, "created_at": "2026-12-08T10:03:00.000Z"],
            ["id": "a3", "session_id": "se1", "user_id": "bot", "type": "elicitation", "body": "Which branch?", "signal": "select", "ephemeral": false, "created_at": "2026-12-08T10:04:00.000Z",
             "signal_metadata": ["options": [["value": "main"], ["value": "release/1.4", "label": "Release 1.4"]]]],
        ],
    ], seq: 10)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func agentUsersSessionsAndDelegationDecode() throws {
    let ws = try agentFixture()
    #expect(ws.users["bot"]?.isAgent == true)
    #expect(ws.users["bot"]?.agentTeams == ["eng"])
    #expect(ws.users["gh"]?.isAgent == false)
    #expect(ws.agentUsers.map(\.name) == ["Coder", "Reviewer"])
    // Delegation menu: agents whose reach includes the issue's team.
    #expect(AgentSessionRules.agents(Array(ws.users.values), team: "eng").map(\.id) == ["bot", "all"])
    #expect(AgentSessionRules.agents(Array(ws.users.values), team: "ops").map(\.id) == ["all"])
    #expect(ws.issues["i1"]?.delegateId == "bot")
    #expect(ws.issues["i1"]?.assigneeId == "u1")
    #expect(ws.delegatedIssues("bot").map(\.id) == ["i1"])
    // An agent's user page lists what is delegated to it.
    var page = IssueFilter(scope: .all)
    page.delegateId = "bot"
    #expect(ws.issues.values.filter { page.matches($0, in: ws) }.map(\.id) == ["i1"])
    // Dismissed sessions are left out unless asked for.
    #expect(ws.agentSessions(issue: "i1").map(\.id) == ["se1"])
    #expect(ws.agentSessions(issue: "i1", dismissed: true).map(\.id) == ["se2", "se1"])
    let s = try #require(ws.agentSessions(issue: "i1").first)
    #expect(s.status == .awaitingInput)
    #expect(s.status.label == "Needs input")
    #expect(s.externalLinks == [AgentLink(label: "Coder run", url: "https://coder.example/runs/1")])
    #expect(AgentSessionRules.progress(s.plan) == (1, 3))
    #expect(AgentSessionRules.title(s, agent: "Coder") == "Fix resume")
    var untitled = s
    untitled.summary = nil
    #expect(AgentSessionRules.title(untitled, agent: "Coder") == "Delegated to Coder")
    // Delegating writes `delegate_id` and keeps the assignee.
    ws.setDelegate(["i2"], to: "all")
    #expect(ws.issues["i2"]?.delegateId == "all")
    ws.setDelegate(["i2"], to: nil)
    #expect(ws.issues["i2"]?.delegateId == nil)
}

@MainActor
@Test func agentTimelineHidesStaleEphemeralEntriesAndOffersChoicesAndStop() throws {
    let ws = try agentFixture()
    let s = try #require(ws.agentSessions(issue: "i1").first)
    let all = ws.agentActivities(session: "se1")
    #expect(all.map(\.id) == ["a1", "a2", "a3"])
    // The ephemeral thought is no longer the newest entry, so it is hidden.
    #expect(AgentSessionRules.visible(all).map(\.id) == ["a2", "a3"])
    #expect(AgentSessionRules.visible(Array(all.prefix(1))).map(\.id) == ["a1"])
    #expect(AgentSessionRules.actionLine(all[1]) == "Searched resume_token")
    let choice = try #require(AgentSessionRules.pendingChoice(s, all))
    #expect(choice.options == [AgentOption(value: "main", label: "main"), AgentOption(value: "release/1.4", label: "Release 1.4")])
    #expect(AgentSessionRules.canStop(s))
    var done = s
    done.status = .complete
    #expect(AgentSessionRules.pendingChoice(done, all) == nil)
    #expect(!AgentSessionRules.canStop(done))
}

@MainActor
@Test func accountLinkingShowsOnlyForThePersonItNames() throws {
    let row: Row = ["id": "x", "session_id": "se1", "type": "elicitation", "body": "Link GitHub", "signal": "auth", "created_at": "2026-12-08T10:06:00.000Z",
                    "signal_metadata": ["url": "https://coder.example/link", "userId": "u1", "providerName": "GitHub"]]
    let a = try #require(AgentActivity(row: row))
    let ws = try agentFixture()
    let s = try #require(ws.agentSessions(issue: "i1").first)
    #expect(AgentSessionRules.pendingAuth(s, [a], me: "u1")?.authURL == "https://coder.example/link")
    #expect(AgentSessionRules.pendingAuth(s, [a], me: "u2") == nil)
    #expect(a.providerName == "GitHub")
}

@MainActor
@Test func delegateFiltersMatchTheDelegatedAgent() throws {
    let ws = try agentFixture()
    let f = ViewFilter(conditions: [FilterCondition(.delegate, .in, ["bot"])])
    #expect(ws.issues.values.filter { f.matches($0, in: ws) }.map(\.id) == ["i1"])
    let none = ViewFilter(conditions: [FilterCondition(.delegate, .empty)])
    #expect(ws.issues.values.filter { none.matches($0, in: ws) }.map(\.id) == ["i2"])
    #expect(FilterCondition.Field.delegate.title == "Delegate")
}

@Test func installedAgentsAndGuidanceDecode() throws {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let list = try d.decode(InstalledAgents.self, from: Data("""
    {"agents":[{"client_id":"c1","user_id":"bot","name":"Coder","description":"Writes code","developer":"Fixture Labs","icon_url":null,"scopes":["read","app:mentionable"],"mentionable":true,"assignable":false,"teams":["eng"],"hidden_teams":1,"installed_by":"Adam","installed_at":"2026-12-08T10:00:00.000Z","open_sessions":2,"delegated_issues":3,"has_webhook":true}],"can_manage":true}
    """.utf8))
    #expect(list.agents.first?.teams == ["eng"])
    #expect(list.agents.first?.hiddenTeams == 1)
    #expect(list.canManage)
    let g = try d.decode(AgentGuidanceState.self, from: Data("""
    {"workspace":{"body":"Write tests first.","updated_by":"Olga","updated_at":"2026-12-08T10:00:00.000Z","can_edit":true},"teams":[{"team_id":"eng","body":"Branches start with eng/.","updated_by":"Adam","updated_at":"2026-12-08T11:00:00.000Z"}],"editable_teams":["eng"]}
    """.utf8))
    #expect(g.body(team: nil) == "Write tests first.")
    #expect(g.body(team: "eng") == "Branches start with eng/.")
    #expect(g.body(team: "ops") == "")
}

@Test func codingChangesOnlyUseTheHostedWorkersAction() throws {
    var row = try #require(AgentActivity(row: [
        "id": "proposal", "session_id": "s", "type": "action", "user_id": "tangent-hosted-coder",
        "action": "Proposed changes", "parameter": "1 added · 2 deleted"
    ]))
    #expect(AgentSessionRules.proposedChanges(row) == "1 added · 2 deleted")
    row.userId = "other"
    #expect(AgentSessionRules.proposedChanges(row) == nil)
    #expect(AgentSessionRules.actionLine(row) == "Proposed changes 1 added · 2 deleted")
    row.userId = "tangent-hosted-coder"
    row.kind = .thought
    #expect(AgentSessionRules.proposedChanges(row) == nil)
}

@Test func agentWorkPreservesTheReviewedVersionAndRestrictsGuestNavigation() throws {
    let data = Data(#"{"id":"work","issue_id":"issue","brief":"Test retries","worker":"qa","status":"review","version":7,"summary":"Passed","evidence":"test-17"}"#.utf8)
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    let item = try decoder.decode(AgentWorkItem.self, from: data)
    #expect(item.issueId == "issue")
    #expect(item.status == .review)
    #expect(item.evidence == "test-17")
    #expect(item.version == 7)
    #expect(MemberRules.guestClosedPlaces.contains(.agentWork))
}
