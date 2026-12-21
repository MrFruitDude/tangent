import Foundation
import Testing
@testable import TangentKit

// PROJ-23/24 project statuses, PROJ-26/27/28 project label groups, team labels and filtering,
// PROJ-29..32 dependencies (violations, filters, rescheduling) and PROJ-45 milestones on the
// timeline (`ProjectTaxonomy.swift`).

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let ts: JSON = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "project_statuses_custom": true], ["id": "t2", "key": "APP", "name": "Apps"]],
        "project_statuses": [
            ["id": "ws-backlog", "name": "Backlog", "type": "backlog", "position": 0, "created_at": ts],
            ["id": "ws-planned", "name": "Planned", "type": "planned", "position": 1, "created_at": ts],
            ["id": "ws-started", "name": "In Progress", "type": "started", "position": 2, "created_at": ts],
            ["id": "ws-review", "name": "In review", "type": "started", "position": 2.5, "created_at": ts],
            ["id": "ws-paused", "name": "Paused", "type": "paused", "position": 3, "created_at": ts],
            ["id": "ws-done", "name": "Completed", "type": "completed", "position": 4, "created_at": ts],
            ["id": "ws-cancel", "name": "Canceled", "type": "canceled", "position": 5, "created_at": ts],
            ["id": "t1-started", "team_id": "t1", "name": "Building", "type": "started", "position": 0, "created_at": ts],
            ["id": "t1-planned", "team_id": "t1", "name": "Queued", "type": "planned", "position": 0, "created_at": ts],
        ],
        "project_labels": [
            ["id": "size", "name": "Size", "is_group": true, "exclusive": true, "created_at": ts],
            ["id": "small", "name": "Small", "parent_id": "size", "created_at": ts],
            ["id": "large", "name": "Large", "parent_id": "size", "created_at": ts],
            ["id": "infra", "name": "Infra", "created_at": ts],
            ["id": "t1-mobile", "name": "Mobile", "team_id": "t1", "created_at": ts],
            ["id": "t2-mobile", "name": "mobile", "team_id": "t2", "created_at": "2026-12-02T00:00:00.000Z"],
        ],
        "projects": [
            // api blocks app, app blocks web; ops is unrelated.
            ["id": "api", "name": "API", "status": "started", "status_id": "t1-started", "team_ids": ["t1"], "lead_team_id": "t1",
             "start_date": "2027-01-04", "target_date": "2027-01-29", "label_ids": ["small", "infra", "t1-mobile"], "sort_order": 1],
            ["id": "app", "name": "App", "status": "planned", "team_ids": ["t2"], "lead_team_id": "t2",
             "start_date": "2027-02-01", "target_date": "2027-02-26", "label_ids": ["t2-mobile"], "sort_order": 2],
            ["id": "web", "name": "Web", "status": "started", "status_id": "ws-review", "team_ids": ["t2"], "lead_team_id": "t2",
             "start_date": "2027-03-01", "target_date": "2027-03-26", "sort_order": 3],
            ["id": "next", "name": "Next", "status": "backlog", "team_ids": ["t2"], "lead_team_id": "t2",
             "start_date": "2027-04-05", "target_date": "2027-04-30", "sort_order": 4],
            ["id": "ops", "name": "Ops", "status": "planned", "team_ids": ["t2"], "lead_team_id": "t2", "target_date": "2027-02-15", "sort_order": 5],
        ],
        "project_relations": [
            ["id": "r1", "project_id": "api", "related_project_id": "app", "created_at": ts],
            ["id": "r2", "project_id": "app", "related_project_id": "web", "created_at": ts],
            ["id": "r3", "project_id": "web", "related_project_id": "next", "created_at": ts],
        ],
        "milestones": [
            ["id": "m1", "project_id": "api", "name": "Alpha", "target_date": "2027-01-15", "sort_order": 1],
            ["id": "m2", "project_id": "api", "name": "Beta", "target_date": "2027-01-22", "sort_order": 2],
            ["id": "m3", "project_id": "api", "name": "Undated", "sort_order": 3],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "In API", "state_id": "s", "project_id": "api", "sort_order": 1, "created_at": ts],
            ["id": "i2", "team_id": "t2", "number": 1, "title": "In App", "state_id": "s", "project_id": "app", "sort_order": 1, "created_at": ts],
            ["id": "i3", "team_id": "t2", "number": 2, "title": "Loose", "state_id": "s", "sort_order": 1, "created_at": ts],
        ],
    ], seq: 1)
    return ws
}

@MainActor
@Test func statusSetsFollowTheLeadTeamAndKeepTypes() throws {
    let ws = try fixture()
    // TNG has its own set; APP uses the workspace's, ordered by type then position.
    #expect(ws.projectStatusSet(for: ws.projects["api"]!).map(\.name) == ["Queued", "Building"])
    #expect(ws.projectStatusSet(team: nil).map(\.name) == ["Backlog", "Planned", "In Progress", "In review", "Paused", "Completed", "Canceled"])
    #expect(ws.statusName(of: ws.projects["api"]!) == "Building")
    #expect(ws.statusName(of: ws.projects["web"]!) == "In review")
    // Without a status id, the first status of the type in the project's set.
    #expect(ws.statusName(of: ws.projects["app"]!) == "Planned")
    // Picking a status sends its type with it.
    ws.setProjectStatus("app", statusId: "ws-done")
    let m = try #require(ws.store.outbox().last)
    #expect(m.data["status_id"] == .string("ws-done") && m.data["status"] == .string("completed"))
    #expect(ws.projects["app"]?.status == .completed)
    // Each type keeps one status in a set.
    #expect(ws.canDeleteProjectStatus("ws-review"))
    #expect(!ws.canDeleteProjectStatus("ws-paused"))
    // Grouping by status shows each custom status as its own group, in lifecycle order.
    let groups = ws.projectGroups(ws.projects.values.sorted { $0.sortOrder < $1.sortOrder }, by: .status).map { "\($0.title): \($0.projects.map(\.id).joined(separator: ","))" }
    #expect(groups == ["Backlog: next", "Planned: ops", "Building: api", "In review: web", "Completed: app"])
    // Reordering within a type lands between neighbours.
    ws.moveProjectStatus("ws-review", before: "ws-started")
    #expect(ws.projectStatusSet(team: nil).filter { $0.type == .started }.map(\.name) == ["In review", "In Progress"])
}

/// PROJ-24: a sub-team without its own set uses its nearest parent's with one, else the workspace's.
@MainActor
@Test func subTeamsInheritTheirParentsProjectStatuses() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let ts: JSON = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "project_statuses_custom": true], ["id": "t2", "key": "APP", "name": "Apps"],
                  ["id": "t3", "key": "IOS", "name": "iOS", "parent_team_id": "t1"], ["id": "t4", "key": "WCH", "name": "Watch", "parent_team_id": "t3"],
                  ["id": "t5", "key": "WEB", "name": "Web", "parent_team_id": "t2"]],
        "project_statuses": [
            ["id": "ws-started", "name": "In Progress", "type": "started", "position": 2, "created_at": ts],
            ["id": "t1-started", "team_id": "t1", "name": "Building", "type": "started", "position": 0, "created_at": ts],
        ],
        "projects": [
            ["id": "phone", "name": "Phone", "status": "started", "team_ids": ["t4"], "lead_team_id": "t4", "sort_order": 1],
            ["id": "site", "name": "Site", "status": "started", "team_ids": ["t5"], "lead_team_id": "t5", "sort_order": 2],
        ],
    ], seq: 1)
    let phone = try #require(ws.projects["phone"])
    #expect(ws.statusSetOwner(for: phone) == "t1", "two levels up")
    #expect(ws.statusName(of: phone) == "Building")
    #expect(ws.inheritedProjectStatusOwner(team: "t3") == "t1")
    #expect(ws.inheritedProjectStatusOwner(team: "t1") == nil, "a team's own parent chain, not itself")
    // A sub-team whose parents have no set of their own uses the workspace's.
    #expect(ws.statusSetOwner(for: ws.projects["site"]!) == nil)
    #expect(ws.statusName(of: ws.projects["site"]!) == "In Progress")
}

@MainActor
@Test func labelGroupsAreExclusiveAndSameNamedTeamLabelsMerge() throws {
    let ws = try fixture()
    // A single-choice group swaps its label; others stay.
    #expect(ws.projectLabelIds(afterToggling: "large", in: ["small", "infra"]) == ["infra", "large"])
    #expect(ws.projectLabelIds(afterToggling: "infra", in: ["small", "infra"]) == ["small"])
    // TNG's "Mobile" and APP's "mobile" read as one label; grouped ones stay apart.
    let merged = ws.mergedProjectLabels(Array(ws.projectLabels.values))
    let mobile = try #require(merged.first { $0.name.lowercased() == "mobile" })
    #expect(Set(mobile.ids) == ["t1-mobile", "t2-mobile"])
    #expect(merged.count == 4) // Infra, Large, Mobile, Small
    // A project is offered the workspace's labels and its own teams' only.
    #expect(ws.availableProjectLabels(for: ws.projects["app"]).map(\.id).sorted() == ["infra", "large", "small", "t2-mobile"])
    // The label group column shows the project's label in that group.
    #expect(ws.labels(of: ws.projects["api"]!, inGroup: "size").map(\.name) == ["Small"])
}

@MainActor
@Test func projectsFilterAndGroupByLabelAndIssuesNarrowByTheirProjectsLabels() throws {
    let ws = try fixture()
    let all = ws.projects.values.sorted { $0.sortOrder < $1.sortOrder }
    // Filter by merged label (both ids) finds both teams' projects.
    var f = ProjectFilter()
    f.conditions = [ProjectCondition(.label, .in, ["t1-mobile", "t2-mobile"])]
    #expect(ws.projects(all, matching: f).map(\.id) == ["api", "app"])
    // Group by label: one Mobile group across teams; by the Size group.
    let byLabel = ws.projectGroups(all, by: .label).map { "\($0.title): \($0.projects.map(\.id).joined(separator: ","))" }
    #expect(byLabel == ["Infra: api", "Mobile: api,app", "Size / Small: api", "No labels: web,next,ops"])
    let bySize = ws.projectGroups(all, by: .labelGroup, labelGroupId: "size").map { "\($0.title): \($0.projects.map(\.id).joined(separator: ","))" }
    #expect(bySize == ["Small: api", "No Size: app,web,next,ops"])
    // Issues by their project's labels.
    let issues = ViewFilter(conditions: [FilterCondition(.projectLabel, .in, ["infra"])])
    #expect(ws.issues.values.filter { issues.matches($0, in: ws) }.map(\.id) == ["i1"])
    let none = ViewFilter(conditions: [FilterCondition(.projectLabel, .empty)])
    #expect(ws.issues.values.filter { none.matches($0, in: ws) }.map(\.id) == ["i3"])
}

@MainActor
@Test func dependencyFactsViolationsAndTheViolatedFilter() throws {
    let ws = try fixture()
    #expect(ws.blocking("api").map(\.relatedProjectId) == ["app"])
    #expect(ws.blockedBy("web").map(\.projectId) == ["app"])
    #expect(!ws.isViolated(ws.projectRelations["r1"]!))
    #expect(ws.dependencyFacts("app") == ["any", "blocking", "blockedBy"])
    #expect(ws.dependencyFacts("ops").isEmpty)
    // API slips past App's start: violated, on both ends.
    ws.updateProject("api", ["target_date": .string("2027-02-10")])
    #expect(ws.isViolated(ws.projectRelations["r1"]!))
    let all = Array(ws.projects.values)
    let violated = ProjectFilter(conditions: [ProjectCondition(.dependency, .in, [DependencyFilter.violated.rawValue])])
    #expect(ws.projects(all, matching: violated).map(\.id).sorted() == ["api", "app"])
    let blocked = ProjectFilter(conditions: [ProjectCondition(.dependency, .in, ["blockedBy"])])
    #expect(ws.projects(all, matching: blocked).map(\.id).sorted() == ["app", "next", "web"])
    let any = ProjectFilter(conditions: [ProjectCondition(.dependency, .notIn, ["any"])])
    #expect(ws.projects(all, matching: any).map(\.id) == ["ops"])
    // Loops and duplicates are refused locally.
    #expect(ws.dependencyWouldLoop(blocker: "next", blocked: "api"))
    #expect(ws.addDependency(blocker: "next", blocked: "api") == nil)
    #expect(ws.addDependency(blocker: "app", blocked: "api") == nil)
    #expect(ws.addDependency(blocker: "ops", blocked: "next") != nil)
}

@MainActor
@Test func reschedulingMovesTheUnstartedChainOrHoldsOrMovesAll() throws {
    let ws = try fixture()
    // Default: App (planned) moves; Web (started) stays; Next (backlog), further down, moves.
    let chain = ws.rescheduleMoves("api", byDays: 7)
    #expect(chain.map(\.projectId) == ["api", "app", "next"] || Set(chain.map(\.projectId)) == ["api", "app", "next"])
    let app = try #require(chain.first { $0.projectId == "app" })
    #expect(app.startDate == "2027-02-08" && app.targetDate == "2027-03-05")
    // ⌘: only the dragged project; ⇧: the whole chain, whatever its status.
    #expect(ws.rescheduleMoves("api", byDays: 7, mode: .hold).map(\.projectId) == ["api"])
    #expect(Set(ws.rescheduleMoves("api", byDays: 7, mode: .all).map(\.projectId)) == ["api", "app", "web", "next"])
    // Applying it is one batch and the replica shows the new dates at once.
    let moved = ws.reschedule("api", byDays: -3)
    #expect(Set(moved) == ["api", "app", "next"])
    #expect(ws.projects["api"]?.startDate == "2027-01-01" && ws.projects["next"]?.targetDate == "2027-04-27")
    #expect(ws.projects["web"]?.startDate == "2027-03-01")
}

@MainActor
@Test func milestonesAreAddedMovedAndDeletedOnTheTimeline() throws {
    let ws = try fixture()
    let id = ws.addMilestone(projectId: "api", on: "2027-01-20")
    #expect(ws.milestones[id]?.targetDate == "2027-01-20")
    // Dragging several moves them together; undated ones stay put.
    ws.moveMilestones(["m1", "m2", "m3"], byDays: 3)
    #expect(ws.milestones["m1"]?.targetDate == "2027-01-18" && ws.milestones["m2"]?.targetDate == "2027-01-25")
    #expect(ws.milestones["m3"]?.targetDate == nil)
    ws.deleteMilestone(id)
    #expect(ws.milestones[id] == nil)
    #expect(ProjectDays.between("2027-01-15", "2027-02-01") == 17)
}
