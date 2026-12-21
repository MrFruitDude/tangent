import Foundation
import Testing
@testable import TangentKit

/// Projects with priorities, members, fuzzy dates and milestones, as the server sends them.
@MainActor
private func projectsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let recent = ISO8601DateFormatter().string(from: Date().addingTimeInterval(-2 * 86_400))
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t2", "key": "APP", "name": "Apple Apps"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "projects": [
            // sort_order runs high → low in lists.
            ["id": "pa", "name": "Alpha", "status": "started", "team_ids": ["t1"], "priority": 2, "sort_order": 6, "identifier": "P-TNG-1",
             "lead_team_id": "t1", "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pb", "name": "Bravo", "status": "planned", "team_ids": ["t2"], "priority": 2, "sort_order": 5, "lead_id": "u1",
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pc", "name": "Charlie", "status": "planned", "team_ids": ["t1", "t2"], "lead_team_id": "t2", "priority": 1, "sort_order": 4,
             "member_ids": ["u1"], "target_date": "2027-03-31", "target_date_resolution": "quarter", "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pd", "name": "Delta", "status": "completed", "team_ids": ["t1"], "lead_id": "u1", "sort_order": 3,
             "target_date": "2027-02-14", "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pe", "name": "Echo", "status": "backlog", "team_ids": ["t1"], "creator_id": "u1", "sort_order": 2,
             "target_date": "2027-12-31", "target_date_resolution": "half", "created_at": .string(recent)],
            ["id": "pz", "name": "Zulu", "status": "planned", "team_ids": ["t1"], "sort_order": 1, "deleted_at": "2026-12-01T00:00:00.000Z",
             "created_at": "2026-01-01T00:00:00.000Z"],
        ],
        "milestones": [
            ["id": "m1", "project_id": "pa", "name": "Protocol frozen", "target_date": "2027-01-10", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "m2", "project_id": "pa", "name": "Public beta", "description": "Open to all", "target_date": "2027-02-15", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "m3", "project_id": "pa", "name": "Launch", "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Freeze", "state_id": "s-done", "project_id": "pa", "milestone_id": "m1", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Beta invite", "state_id": "s-todo", "project_id": "pa", "milestone_id": "m2", "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Beta docs", "state_id": "s-done", "project_id": "pa", "milestone_id": "m2", "label_ids": []],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Loose", "state_id": "s-todo", "project_id": "pa", "label_ids": []],
        ],
        "favorites": [["id": "f1", "user_id": "u1", "kind": "project", "target_id": "pz", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"]],
    ], seq: 10)
    return ws
}

@MainActor @Test func projectPropertiesDecode() throws {
    let ws = try projectsFixture()
    let c = try #require(ws.projects["pc"])
    #expect(c.priority == .urgent && c.memberIds == ["u1"] && c.leadTeamId == "t2")
    #expect(c.targetResolution == .quarter && ws.fuzzyLabel(c.targetDate, c.targetResolution) == "Q1 2027")
    #expect(ws.projects["pa"]?.identifier == "P-TNG-1")
    #expect(ws.projectTeams("pc").map(\.key) == ["APP", "TNG"], "lead team first")
}

@MainActor @Test func deletedProjectsLeaveListsAndComeBack() throws {
    let ws = try projectsFixture()
    #expect(!ws.sortedProjects.contains { $0.id == "pz" })
    #expect(ws.deletedProjects().map(\.id) == ["pz"])
    #expect(ws.myFavorites.isEmpty, "a favorite of a deleted project is hidden")
    #expect(ws.searchProjects("Zulu").isEmpty, "search leaves out Recently deleted")
    #expect(ws.searchProjects("Alpha").map(\.id) == ["pa"])
    let deletedAt = try #require(ws.projects["pz"]?.deletedAt)
    #expect(ws.daysUntilPurge(ws.projects["pz"]!, now: deletedAt.addingTimeInterval(10 * 86_400)) == 20)
    #expect(ws.daysUntilPurge(ws.projects["pz"]!, now: deletedAt.addingTimeInterval(40 * 86_400)) == 0)

    // Deleting is an update (soft); restoring clears the stamp.
    ws.deleteProject("pa")
    #expect(ws.projects["pa"]?.deletedAt != nil)
    #expect(ws.store.outbox().last?.kind == "update")
    #expect(ws.deletedProjects(team: "t1").map(\.id).contains("pa"))
    #expect(!ws.rankedProjects().contains { $0.id == "pa" })
    ws.restoreProject("pa")
    #expect(ws.projects["pa"]?.deletedAt == nil)
    #expect(ws.sortedProjects.contains { $0.id == "pa" })
    // Forever: a real delete, only from Recently deleted.
    ws.deleteProjectForever("pa")
    #expect(ws.projects["pa"] != nil, "not deleted, so nothing happens")
    ws.deleteProjectForever("pz")
    #expect(ws.projects["pz"] == nil && ws.store.outbox().last?.kind == "delete")
}

@MainActor @Test func projectPickerRanking() throws {
    let ws = try projectsFixture()
    // Lead (Bravo), member (Charlie), recently created by me (Echo), the rest (Alpha); closed (Delta) last; deleted (Zulu) out.
    #expect(ws.rankedProjects().map(\.name) == ["Bravo", "Charlie", "Echo", "Alpha", "Delta"])
    // Someone else sees no personal tiers: the issue's team first, then list order.
    ws.meId = "u2"
    #expect(ws.rankedProjects(team: "t2").map(\.name) == ["Bravo", "Charlie", "Alpha", "Echo", "Delta"])
}

@MainActor @Test func priorityGroupsAndReorder() throws {
    let ws = try projectsFixture()
    let groups = ws.projectGroups(ws.sortedProjects, by: .priority)
    #expect(groups.map(\.title) == ["Urgent", "High", "Medium", "Low", "No priority"])
    #expect(groups[1].projects.map(\.name) == ["Alpha", "Bravo"])

    // Within a group: Bravo before Alpha.
    ws.moveProject("pb", priority: .high, before: "pa")
    #expect(ws.projectGroups(ws.sortedProjects, by: .priority)[1].projects.map(\.name) == ["Bravo", "Alpha"])
    // And back to last.
    ws.moveProject("pb", priority: .high)
    #expect(ws.projectGroups(ws.sortedProjects, by: .priority)[1].projects.map(\.name) == ["Alpha", "Bravo"])
    // Into another group: the priority changes, placed before Charlie.
    ws.moveProject("pa", priority: .urgent, before: "pc")
    let after = ws.projectGroups(ws.sortedProjects, by: .priority)
    #expect(after[0].projects.map(\.name) == ["Alpha", "Charlie"])
    #expect(ws.projects["pa"]?.priority == .urgent)
    #expect(after[1].projects.map(\.name) == ["Bravo"])
    // Into an empty group.
    ws.moveProject("pb", priority: .low)
    #expect(ws.projects["pb"]?.priority == .low)

    // Bulk: one batch of updates.
    let before = ws.store.outbox().count
    ws.setProjectPriority(["pd", "pe"], .medium)
    #expect(ws.store.outbox().count == before + 2)
    #expect(ws.projectGroups(ws.sortedProjects, by: .priority)[2].projects.map(\.name) == ["Delta", "Echo"])
}

@MainActor @Test func fuzzyDatesGroupAndFilter() throws {
    let ws = try projectsFixture()
    // Grouping by target: Q1 2027 (Charlie), Feb 2027 (Delta, an exact day groups by month), H2 2027 (Echo), then none.
    let groups = ws.projectGroups(ws.sortedProjects, by: .target)
    #expect(groups.map(\.title) == ["Q1 2027", "Feb 2027", "H2 2027", "No target date"])
    #expect(groups.last?.projects.map(\.name) == ["Alpha", "Bravo"])

    // Filters: a quarter holds the quarter target and the day inside it; a month holds only the day.
    let q1 = ProjectPeriod(resolution: .quarter, start: "2027-02-01")
    #expect(q1.start == "2027-01-01" && q1.end == "2027-03-31" && q1.title == "Q1 2027")
    #expect(ws.projects(ws.sortedProjects, targetIn: q1).map(\.name) == ["Charlie", "Delta"])
    #expect(ws.projects(ws.sortedProjects, targetIn: ProjectPeriod(resolution: .month, start: "2027-02-01")).map(\.name) == ["Delta"])
    #expect(ws.projects(ws.sortedProjects, targetIn: ProjectPeriod(resolution: .year, start: "2027-06-01")).map(\.name) == ["Charlie", "Delta", "Echo"])
    #expect(ws.targetPeriods(ws.sortedProjects).map(\.title) == ["Q1 2027", "Feb 2027", "Q4 2027"])

    // Setting a fuzzy target snaps it to the period's last day; a start to its first.
    ws.setProjectDate("pa", target: true, day: "2027-05-10", resolution: .half)
    #expect(ws.projects["pa"]?.targetDate == "2027-06-30" && ws.projects["pa"]?.targetResolution == .half)
    ws.setProjectDate("pa", target: false, day: "2027-05-10", resolution: .quarter)
    #expect(ws.projects["pa"]?.startDate == "2027-04-01")
    ws.setProjectDate("pa", target: true, day: nil)
    #expect(ws.projects["pa"]?.targetDate == nil)
    #expect(FuzzyDate.snap("2028-02-10", .month, end: true) == "2028-02-29")
    #expect(FuzzyDate.label("2027-11-30", .half) == "H2 2027" && FuzzyDate.label("2027-11-30", .day) == nil)
}

@MainActor @Test func membersAndLeadTeam() throws {
    let ws = try projectsFixture()
    ws.toggleProjectMember("pa", "u2")
    #expect(ws.projects["pa"]?.memberIds == ["u2"])
    ws.toggleProjectMember("pa", "u2")
    #expect(ws.projects["pa"]?.memberIds == [])
    ws.setLeadTeam("pa", "t2")
    #expect(ws.projects["pa"]?.leadTeamId == "t2" && ws.projects["pa"]?.teamIds == ["t1", "t2"])
}

@MainActor @Test func milestoneOrderLinkFocusAndSuggestions() throws {
    let ws = try projectsFixture()
    // Protocol frozen is done (1/1), so Public beta is in focus at 50%.
    #expect(ws.focusMilestone(of: "pa")?.name == "Public beta")
    #expect(ws.milestonePercent("m2") == 50 && ws.milestonePercent("m1") == 100 && ws.milestonePercent("m3") == 0)
    #expect(ws.milestoneLink("m2") == "tangent://milestone/m2")

    // Suggestions leave out finished milestones; a title word wins, then focus, then date.
    #expect(ws.suggestedMilestones(projectId: "pa").map(\.name) == ["Public beta", "Launch"])
    #expect(ws.suggestedMilestones(projectId: "pa", title: "Launch checklist").map(\.name) == ["Launch", "Public beta"])

    ws.moveMilestone("m3", to: 0)
    #expect(ws.milestones(of: "pa").map(\.name) == ["Launch", "Protocol frozen", "Public beta"])
    ws.moveMilestone("m3", to: 2)
    #expect(ws.milestones(of: "pa").map(\.name) == ["Protocol frozen", "Public beta", "Launch"])
}

@MainActor @Test func milestoneBecomesAProject() throws {
    let ws = try projectsFixture()
    ws.updateProject("pa", ["lead_id": "u2", "label_ids": ["l1"]])
    let id = try #require(ws.convertMilestoneToProject("m2"))
    let p = try #require(ws.projects[id])
    #expect(p.name == "Public beta" && p.description == "Open to all" && p.targetDate == "2027-02-15")
    #expect(p.leadId == "u2" && p.teamIds == ["t1"] && p.leadTeamId == "t1" && p.priority == .high && p.labelIds == ["l1"] && p.status == .planned)
    #expect(ws.issues["i2"]?.projectId == id && ws.issues["i2"]?.milestoneId == nil)
    #expect(ws.issues["i3"]?.projectId == id)
    #expect(ws.issues["i4"]?.projectId == "pa", "issues outside the milestone stay")
    #expect(ws.milestones["m2"] == nil)
    // One batch: create, two issue moves, the delete.
    #expect(ws.store.outbox().suffix(4).map(\.kind) == ["create", "update", "update", "delete"])
}
