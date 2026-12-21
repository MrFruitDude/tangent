import Foundation
import Testing
@testable import TangentKit

/// A small tree: Company (active) holds Apps (planned) and Growth (active); Apps holds Mac (active),
/// which also sits under Growth. Projects hang at every level; milestones on two of them.
@MainActor
private func treeFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t2", "key": "APP", "name": "Apple Apps"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0],
                            ["id": "s2", "team_id": "t1", "name": "Done", "type": "completed", "position": 1]],
        "projects": [
            ["id": "p1", "name": "Company site", "status": "started", "team_ids": ["t1"], "health": "on_track"],
            ["id": "p2", "name": "Mac beta", "status": "started", "team_ids": ["t1"], "health": "at_risk"],
            ["id": "p3", "name": "Referrals", "status": "started", "team_ids": ["t1"], "health": "off_track"],
            ["id": "p4", "name": "Icons", "status": "planned", "team_ids": ["t1"]],
            ["id": "p5", "name": "Sync", "status": "started", "team_ids": ["t1"]],
        ],
        "initiatives": [
            ["id": "co", "name": "Company", "status": "active", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "apps", "name": "Apps", "status": "planned", "parent_id": "co", "lead_team_id": "t2", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "grow", "name": "Growth", "status": "active", "parent_id": "co", "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "mac", "name": "Mac", "status": "active", "parent_id": "apps", "lead_team_id": "t2", "sort_order": 4, "created_at": "2026-12-01T00:00:00.000Z",
             "last_update_at": "2026-12-05T00:00:00.000Z"],
            ["id": "solo", "name": "Solo", "status": "planned", "sort_order": 5, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "initiative_parents": [
            ["id": "e1", "initiative_id": "apps", "parent_id": "co", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "e2", "initiative_id": "grow", "parent_id": "co", "sort_order": 2, "created_at": "2026-12-01T00:00:01.000Z"],
            ["id": "e3", "initiative_id": "mac", "parent_id": "apps", "sort_order": 1, "created_at": "2026-12-01T00:00:02.000Z"],
            ["id": "e4", "initiative_id": "mac", "parent_id": "grow", "sort_order": 1, "created_at": "2026-12-01T00:00:03.000Z"],
        ],
        "initiative_projects": [
            ["id": "l1", "initiative_id": "co", "project_id": "p1", "sort_order": 1],
            ["id": "l2", "initiative_id": "mac", "project_id": "p2", "sort_order": 1],
            ["id": "l3", "initiative_id": "grow", "project_id": "p3", "sort_order": 1],
            ["id": "l4", "initiative_id": "apps", "project_id": "p4", "sort_order": 1],
            ["id": "l5", "initiative_id": "grow", "project_id": "p2", "sort_order": 2],
            ["id": "l6", "initiative_id": "solo", "project_id": "p5", "sort_order": 1],
        ],
        "milestones": [
            ["id": "m1", "project_id": "p2", "name": "Private beta", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "m2", "project_id": "p2", "name": "Public launch", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "m3", "project_id": "p3", "name": "Launch invites", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "issues": [
            ["id": "x1", "team_id": "t1", "number": 1, "title": "Done", "state_id": "s2", "milestone_id": "m1", "project_id": "p2", "sort_order": 1],
            ["id": "x2", "team_id": "t1", "number": 2, "title": "Open", "state_id": "s1", "milestone_id": "m2", "project_id": "p2", "sort_order": 2],
            ["id": "x3", "team_id": "t1", "number": 3, "title": "Open", "state_id": "s1", "milestone_id": "m3", "project_id": "p3", "sort_order": 3],
        ],
        "initiative_labels": [
            ["id": "half", "name": "Half", "is_group": true, "exclusive": true],
            ["id": "h1", "name": "H1", "parent_id": "half"],
            ["id": "h2", "name": "H2", "parent_id": "half"],
            ["id": "okr", "name": "OKR"],
        ],
        "views": [
            ["id": "v1", "name": "At risk", "kind": "projects", "initiative_id": "co", "shared": true, "sort_order": 2,
             "filters": ["match": "all", "conditions": [["field": "health", "op": "in", "values": ["at_risk", "off_track"]]]], "display": [:]],
            ["id": "v0", "name": "Started", "kind": "projects", "initiative_id": "co", "shared": true, "sort_order": 1,
             "filters": ["match": "all", "conditions": [["field": "projectStatus", "op": "in", "values": ["started"]]]], "display": [:]],
        ],
        "initiative_updates": [
            ["id": "iu1", "initiative_id": "co", "user_id": "u1", "health": "on_track", "body": "Top", "created_at": "2026-12-03T00:00:00.000Z",
             "changes": [["field": "status", "from": "planned", "to": "active"], ["field": "owner_id", "from": nil, "to": "u2"]]],
            ["id": "iu2", "initiative_id": "mac", "user_id": "u1", "health": "at_risk", "body": "Mac", "created_at": "2026-12-05T00:00:00.000Z"],
        ],
        "project_updates": [
            ["id": "pu1", "project_id": "p3", "user_id": "u1", "health": "off_track", "body": "Referrals", "created_at": "2026-12-04T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func subInitiativesHaveSeveralParentsAndStayWithinFiveLevels() throws {
    let ws = try treeFixture()
    #expect(ws.parentIds(of: "mac") == ["apps", "grow"])
    #expect(ws.childIds(of: "co") == ["apps", "grow"])
    #expect(Set(ws.descendantIds(of: "co")) == ["apps", "grow", "mac"])
    #expect(ws.descendantIds(of: "co").filter { $0 == "mac" }.count == 1, "a sub-initiative under two parents counts once")
    #expect(ws.ancestorIds(of: "mac") == ["apps", "grow", "co"])
    #expect(ws.nestingProblem("co", under: "mac") != nil, "no loops")
    #expect(ws.nestingProblem("mac", under: "mac") != nil)
    #expect(ws.nestingProblem("mac", under: "apps") != nil, "already there")
    #expect(ws.nestingProblem("solo", under: "mac") == nil, "co > apps > mac > solo is four levels")
    #expect(!ws.parentOptions(for: "co").contains { $0.id == "mac" })
    // Adding a parent submits a link and, for an initiative without one, sets parent_id.
    #expect(ws.addParent("mac", to: "solo"))
    #expect(ws.parentIds(of: "solo") == ["mac"] && ws.initiatives["solo"]?.parentId == "mac")
    // Build a fifth level and the sixth is refused, as on the server.
    let deep = try #require(ws.createInitiative(name: "Deep"))
    #expect(ws.addParent("solo", to: deep))
    let deeper = try #require(ws.createInitiative(name: "Deeper"))
    #expect(ws.nestingProblem(deeper, under: deep)?.contains("5 levels") == true)
    #expect(!ws.addParent(deep, to: deeper))
    ws.removeParent("mac", from: "solo")
    #expect(ws.parentIds(of: "solo").isEmpty && ws.initiatives["solo"]?.parentId == nil)
}

@MainActor @Test func theOverviewNestsSubInitiativesWithContextParentsAndCollapse() throws {
    let ws = try treeFixture()
    // Active: Company and Growth match; Apps (planned) shows greyed to place Mac (active).
    let active = ws.initiativeTree(in: .active)
    #expect(active.map(\.initiativeId) == ["co", "apps", "mac", "grow", "mac"])
    #expect(active.map(\.depth) == [0, 1, 2, 1, 2])
    #expect(active.filter(\.context).map(\.initiativeId) == ["apps"])
    #expect(Set(active.map(\.id)).count == active.count, "rows are keyed by path")
    // Planned: Apps and Solo match (Solo placed first by manual order); Company is the greyed
    // context above Apps.
    let planned = ws.initiativeTree(in: .planned)
    #expect(planned.map(\.initiativeId) == ["solo", "co", "apps"])
    #expect(planned.map(\.context) == [false, true, false])
    // Collapsing is mine and synced.
    ws.toggleCollapsed("co")
    #expect(ws.initiativeTreeOptions.collapsed == ["co"])
    #expect(ws.initiativeTree(in: .active).map(\.initiativeId) == ["co"])
    #expect(ws.initiativeTree(in: .active).first?.expanded == false && ws.initiativeTree(in: .active).first?.hasChildren == true)
    ws.toggleCollapsed("co")
    #expect(ws.initiativeTree(in: .active).count == 5)
}

@MainActor @Test func projectsAndHealthRollUpThroughSubInitiatives() throws {
    let ws = try treeFixture()
    #expect(ws.rolledUpProjects("co").map(\.id) == ["p1", "p4", "p3", "p2"], "own first, each project once")
    #expect(ws.rolledUpProjects("co", directOnly: true).map(\.id) == ["p1"])
    #expect(ws.isInherited("p2", in: "co") && !ws.isInherited("p1", in: "co"))
    let health = ws.healthRollup("co")
    #expect(health[.onTrack] == 1 && health[.atRisk] == 1 && health[.offTrack] == 1, "\(health)")
    #expect(health[nil] == nil, "planned projects are not active")
    #expect(ws.healthRollup("mac")[.atRisk] == 1)
    // The direct-only toggle is a synced preference.
    var o = ws.initiativeTreeOptions
    o.directProjectsOnly = true
    ws.setInitiativeTreeOptions(o)
    #expect(ws.initiativeTreeOptions.directProjectsOnly)
}

@MainActor @Test func initiativeTabsAndMilestoneTextFilterTheRolledUpProjects() throws {
    let ws = try treeFixture()
    #expect(ws.initiativeTabs("co").map(\.id) == ["v0", "v1"])
    #expect(ws.initiativeProjectList("co", tab: "v1").map(\.id) == ["p3", "p2"], "the tab's filter applies to sub-initiatives' projects too")
    #expect(ws.initiativeProjectList("co", tab: "v1", directOnly: true).isEmpty)
    #expect(ws.nextMilestone(of: "p2")?.name == "Public launch")
    #expect(ws.completedMilestones(of: "p2").map(\.name) == ["Private beta"])
    #expect(ws.initiativeProjectList("co", milestoneText: "launch").map(\.id) == ["p3", "p2"])
    #expect(ws.initiativeProjectList("co", milestoneText: "beta", milestoneScope: .next).isEmpty)
    #expect(ws.initiativeProjectList("co", milestoneText: "BETA", milestoneScope: .completed).map(\.id) == ["p2"])
    let id = ws.createInitiativeTab("co", name: "Planned", filter: ProjectFilter(conditions: [ProjectCondition(.projectStatus, .in, ["planned"])]))
    #expect(ws.initiativeTabs("co").last?.id == id && ws.views[id]?.shared == true)
    #expect(ws.initiativeProjectList("co", tab: id).map(\.id) == ["p4"])
    // A project filter on an initiative sees every parent, through either path.
    #expect(ws.initiativeIds(ofProject: "p2") == ["apps", "co", "grow", "mac"])
}

@MainActor @Test func initiativeLabelsKeepOnePerSingleChoiceGroup() throws {
    let ws = try treeFixture()
    #expect(ws.initiativeLabelGroups.map(\.id) == ["half"])
    #expect(ws.initiativeLabels(inGroup: "half").map(\.name) == ["H1", "H2"])
    ws.toggleInitiativeLabel("co", "h1")
    ws.toggleInitiativeLabel("co", "okr")
    #expect(ws.initiatives["co"]?.labelIds == ["h1", "okr"])
    ws.toggleInitiativeLabel("co", "h2")
    #expect(ws.initiatives["co"]?.labelIds == ["okr", "h2"], "picking H2 replaces H1")
    ws.toggleInitiativeLabel("co", "half")
    #expect(ws.initiatives["co"]?.labelIds == ["okr", "h2"], "a group is never applied")
}

@MainActor @Test func teamInitiativesUpdateChangesAndTheCombinedFeed() throws {
    let ws = try treeFixture()
    #expect(ws.initiatives(ledBy: "t2").map(\.id) == ["mac", "apps"], "active first")
    #expect(!ws.showsInitiativesInSidebar(team: "t2"))
    ws.setShowsInitiativesInSidebar(team: "t2", true)
    #expect(ws.showsInitiativesInSidebar(team: "t2"))
    let u = try #require(ws.initiativeUpdates["iu1"])
    #expect(u.changes.map { ws.describe($0) } == ["Status changed from Planned to Active", "Owner set to Jonas Weber"])
    #expect(ws.initiativeFeed("co", includeChildren: false).map(\.id) == ["i:iu1"])
    #expect(ws.initiativeFeed("co", includeChildren: true).map(\.id) == ["i:iu2", "p:pu1", "i:iu1"])
    // What the next update will carry, from the activity since the last one.
    let activity = try JSONDecoder().decode([InitiativeActivity].self, from: Data("""
    [{"kind": "changed", "at": "2026-12-04T00:00:00.000Z", "field": "status", "from": "planned", "to": "active"},
     {"kind": "changed", "at": "2026-12-06T00:00:00.000Z", "field": "status", "from": "active", "to": "done"},
     {"kind": "changed", "at": "2026-12-06T01:00:00.000Z", "field": "owner_id", "from": "u1", "to": "u2"},
     {"kind": "changed", "at": "2026-12-06T02:00:00.000Z", "field": "owner_id", "from": "u2", "to": "u1"},
     {"kind": "changed", "at": "2026-12-06T03:00:00.000Z", "field": "priority", "from": 1, "to": 2}]
    """.utf8))
    #expect(ws.pendingChanges("mac", activity: activity) == [InitiativeChange(field: "status", from: "active", to: "done")])
}

@Test func theInitiativeGraphGivesEachProjectAWeeklyCompletedShare() throws {
    var cal = Calendar(identifier: .iso8601)
    cal.timeZone = TimeZone(identifier: "UTC")!
    let d = { (s: String) in ISO8601DateFormatter().date(from: s)! }
    let events: [String: [ProgressEvent]] = [
        "a": [ProgressEvent(issueId: "1", at: d("2026-11-02T10:00:00Z"), inScope: true),
              ProgressEvent(issueId: "2", at: d("2026-11-02T10:00:00Z"), inScope: true),
              ProgressEvent(issueId: "1", at: d("2026-11-10T10:00:00Z"), inScope: true, completed: true)],
        "b": [ProgressEvent(issueId: "3", at: d("2026-11-09T10:00:00Z"), inScope: true),
              ProgressEvent(issueId: "3", at: d("2026-11-17T10:00:00Z"), inScope: true, completed: true)],
    ]
    let curves = InitiativeGraph.curves(events, now: d("2026-11-20T00:00:00Z"), calendar: cal)
    #expect(curves.map(\.projectId) == ["a", "b"])
    #expect(curves[0].points.map(\.completed) == [0, 0.5, 0.5])
    #expect(curves[1].points.map(\.completed) == [0, 0, 1], "a project starts at 0 on the shared axis")
    #expect(curves[0].points.map(\.week) == curves[1].points.map(\.week))
    let hover = InitiativeGraph.values(curves, at: d("2026-11-11T00:00:00Z"))
    #expect(hover.map(\.projectId) == ["a", "b"] && hover.map(\.completed) == [0.5, 0])
}
