import Foundation
import Testing
@testable import TangentKit

// Partial-row sweep (issues, views, documents): the project view summary sidebar (VIEW-15).

@MainActor
private func projectsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Admin"], ["id": "u2", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 0], ["id": "t2", "key": "OPS", "name": "Operations", "issue_seq": 0]],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "lead_id": "u1", "team_ids": ["t1"], "health": "on_track", "sort_order": 1],
            ["id": "p2", "name": "Integrations", "status": "started", "lead_id": "u2", "team_ids": ["t1", "t2"], "health": "at_risk", "sort_order": 2],
            ["id": "p3", "name": "Docs", "status": "planned", "team_ids": ["t2"], "sort_order": 3],
            ["id": "p4", "name": "Billing", "status": "started", "lead_id": "u1", "team_ids": ["t1"], "health": "at_risk", "sort_order": 4],
        ],
    ], seq: 1)
    return ws
}

/// VIEW-15: a project view breaks its projects down by lead, team or health, most first and
/// "No …" last; a row narrows the list to its value.
@MainActor @Test func projectViewSummaryBreaksDownByLeadTeamAndHealthAndARowNarrowsTheList() throws {
    let ws = try projectsFixture()
    let all = ws.sortedProjects
    let line = { (rows: [Workspace.SummaryRow]) in rows.map { "\($0.title) \($0.count)" } }
    #expect(line(ws.projectSummary(all, by: .lead)) == ["Admin 2", "Maya Chen 1", "No lead 1"])
    #expect(line(ws.projectSummary(all, by: .team)) == ["Tangent Core 3", "Operations 2"], "a project in two teams counts in both")
    #expect(line(ws.projectSummary(all, by: .health)) == ["At risk 2", "On track 1", "No update 1"])
    // One click: the list keeps only that value, replacing an earlier pick on the same field.
    var f = ProjectFilter().narrowed(.health, to: "at_risk")
    #expect(ws.projects(all, matching: f).map(\.id).sorted() == ["p2", "p4"])
    f = f.narrowed(.health, to: "on_track")
    #expect(f.conditions.count == 1 && ws.projects(all, matching: f).map(\.id) == ["p1"])
    #expect(ws.projects(all, matching: ProjectFilter().narrowed(.lead, to: nil)).map(\.id) == ["p3"], "No lead")
    #expect(ws.projects(all, matching: ProjectFilter().narrowed(.team, to: "t2")).map(\.id).sorted() == ["p2", "p3"])
}
