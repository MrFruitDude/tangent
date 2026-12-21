import Foundation
import Testing
@testable import TangentKit

@MainActor
private func workspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "olga"
    ws.replaceAll(entities: [
        "users": [
            ["id": "olga", "name": "Olga", "email": "olga@x.com", "role": "owner", "active": true],
            ["id": "mia", "name": "Mia", "email": "mia@x.com", "role": "member", "active": true],
        ],
        "teams": [
            ["id": "tng", "key": "TNG", "name": "Tangent", "issue_seq": 0],
            ["id": "app", "key": "APP", "name": "Apps", "issue_seq": 0],
        ],
        "workflow_states": [["id": "s", "team_id": "tng", "name": "Todo", "type": "unstarted", "position": 0]],
        "issues": [
            ["id": "i1", "team_id": "tng", "number": 1, "title": "Waiting", "state_id": "s", "pending_assignee_email": "dana@x.com"],
            ["id": "i2", "team_id": "app", "number": 2, "title": "Mia's", "state_id": "s", "assignee_id": "mia"],
        ],
        "projects": [
            // As a member outside one of its teams receives it (`Access::redact`): no identifier,
            // no lead team, only the teams they see.
            ["id": "p1", "name": "Rebrand", "team_ids": ["tng"], "identifier": .null, "lead_team_id": .null,
             "pending_lead_email": "dana@x.com"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func pendingAssigneesAndLeadsReadFromRowsAndShowAsInvited() throws {
    let ws = try workspace()
    #expect(ws.issues["i1"]?.pendingAssigneeEmail == "dana@x.com")
    #expect(InviteAssign.assigneeTitle(ws.issues["i1"]!, in: ws) == "dana@x.com (invited)")
    #expect(InviteAssign.assigneeTitle(ws.issues["i2"]!, in: ws) == "Mia")
    // A project trimmed for someone outside its other teams still parses, lead invitee and all.
    let p = try #require(ws.projects["p1"])
    #expect(p.identifier == nil && p.leadTeamId == nil && p.pendingLeadEmail == "dana@x.com")
}

@MainActor @Test func invitesNameTheTeamsTheWorkNeeds() throws {
    let ws = try workspace()
    #expect(InviteAssign.teams(forIssues: ["i1", "i2", "i1"], in: ws) == ["app", "tng"])
    #expect(InviteAssign.teams(forProject: "p1", in: ws) == ["tng"])
    #expect(InviteAssign.address("  Dana@Example.com ") == "dana@example.com")
    for bad in ["dana", "dana@", "@x.com", "dana@x", "da na@x.com", "dana@x.com."] {
        #expect(InviteAssign.address(bad) == nil, "\(bad)")
    }
}

@MainActor @Test func assigningAnInviteeReplacesTheAssigneeAndLeadLocally() throws {
    let ws = try workspace()
    ws.assignPending(["i2"], email: "dana@x.com")
    #expect(ws.issues["i2"]?.assigneeId == nil && ws.issues["i2"]?.pendingAssigneeEmail == "dana@x.com")
    ws.leadPending("p1", email: "eve@x.com")
    #expect(ws.projects["p1"]?.pendingLeadEmail == "eve@x.com" && ws.projects["p1"]?.leadId == nil)
}
