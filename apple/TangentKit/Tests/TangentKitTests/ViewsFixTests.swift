import Foundation
import Testing
@testable import TangentKit

/// Two teams (TNG, MOB) with states, cycles, projects (one shared, one deleted), a parent with
/// a sub-issue, labels and a saved view: enough for every grouping to have something to show.
@MainActor
private func viewsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Ola Berg"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 3], ["id": "t2", "key": "MOB", "name": "Mobile", "issue_seq": 1]],
        "labels": [
            ["id": "bug", "name": "Bug", "color": "#E5484D", "is_group": false, "exclusive": false],
            ["id": "eng", "team_id": "t1", "name": "Backend", "color": "#5E6AD2", "is_group": false, "exclusive": false],
            ["id": "app", "team_id": "t2", "name": "Widget", "color": "#5E6AD2", "is_group": false, "exclusive": false],
        ],
        "workflow_states": [
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "m-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "m-review", "team_id": "t2", "name": "In Review", "type": "started", "position": 3],
        ],
        "cycles": [
            ["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-11-30T00:00:00.000Z", "ends_at": "2026-12-14T00:00:00.000Z"],
            ["id": "c9", "team_id": "t2", "number": 9, "starts_at": "2026-11-30T00:00:00.000Z", "ends_at": "2026-12-14T00:00:00.000Z"],
        ],
        "projects": [
            ["id": "p-core", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "sort_order": 3],
            ["id": "p-both", "name": "Launch", "status": "planned", "team_ids": ["t1", "t2"], "sort_order": 2],
            ["id": "p-mob", "name": "Widgets", "status": "started", "team_ids": ["t2"], "sort_order": 1],
            ["id": "p-gone", "name": "Old idea", "status": "planned", "team_ids": ["t1"], "sort_order": 0, "deleted_at": "2026-12-01T00:00:00.000Z"],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Parent", "state_id": "s-todo", "priority": 2, "label_ids": ["bug"], "sort_order": 3],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Child", "state_id": "s-todo", "priority": 3, "label_ids": [], "parent_id": "i1", "sort_order": 2],
            ["id": "m1", "team_id": "t2", "number": 1, "title": "Widget", "state_id": "m-todo", "priority": 0, "label_ids": ["app"], "sort_order": 1],
        ],
        "views": [
            ["id": "v1", "name": "Urgent", "shared": true, "owner_id": "u1", "filters": ["match": "all", "conditions": []], "display": [:]],
            ["id": "v2", "name": "Scratch", "shared": false, "owner_id": "u1", "filters": ["match": "all", "conditions": []], "display": [:]],
        ],
    ], seq: 1)
    return ws
}

private let dec7 = Dates.parse("2026-12-07T12:00:00.000Z")!

// MARK: VIEW-50 show empty groups

@MainActor
@Test func emptyGroupsShowForEveryGroupingWithAndWithoutATeam() throws {
    let ws = try viewsFixture()
    // A filter nothing matches: only empty groups can appear.
    let nothing = ViewFilter(conditions: [FilterCondition(.title, .contains, ["no such issue"])])
    for team in [nil, "t1"] as [String?] {
        for grouping in IssueGrouping.allCases {
            var d = DisplayOptions(grouping: grouping)
            d.showEmptyGroups = false
            #expect(ws.sections(IssueFilter(teamId: team), view: nothing, display: d, now: dec7).isEmpty, "\(grouping) team \(team ?? "-"): off shows nothing")
            d.showEmptyGroups = true
            let shown = ws.sections(IssueFilter(teamId: team), view: nothing, display: d, now: dec7)
            #expect(!shown.isEmpty, "\(grouping) team \(team ?? "-"): on keeps the groups")
            #expect(shown.allSatisfy { $0.issues.isEmpty })
        }
    }
    var d = DisplayOptions(grouping: .status)
    d.showEmptyGroups = true
    // Status without a team: every state, same-named states of the two teams as one.
    #expect(ws.sections(IssueFilter(), view: nothing, display: d, now: dec7).map(\.title) == ["In Review", "Todo", "Backlog", "Done"])
    // Cycles without a team: every team's cycles; with one, only its own.
    d.grouping = .cycle
    #expect(Set(ws.sections(IssueFilter(), view: nothing, display: d, now: dec7).map(\.id)) == ["cycle:c1", "cycle:c9", "cycle:"])
    #expect(ws.sections(IssueFilter(teamId: "t1"), view: nothing, display: d, now: dec7).map(\.id) == ["cycle:c1", "cycle:"])
    // Parent: issues with sub-issues stay as groups, and "No parent issue".
    d.grouping = .parent
    #expect(ws.sections(IssueFilter(), view: nothing, display: d, now: dec7).map(\.id) == ["parent:i1", "parent:"])
    #expect(ws.sections(IssueFilter(teamId: "t2"), view: nothing, display: d, now: dec7).map(\.id) == ["parent:"])
    // Focus: every bucket, but closed work stays hidden when the view hides it.
    d.grouping = .focus
    #expect(ws.sections(IssueFilter(), view: nothing, display: d, now: dec7).count == FocusBucket.allCases.count)
    d.completed = .none
    #expect(!ws.sections(IssueFilter(), view: nothing, display: d, now: dec7).contains { $0.value == .focus(.closed) })
    // With issues, empty groups sit beside full ones.
    d = DisplayOptions(grouping: .priority)
    d.showEmptyGroups = true
    let all = ws.sections(IssueFilter(teamId: "t1"), display: d, now: dec7)
    #expect(all.map(\.id) == ["priority:1", "priority:2", "priority:3", "priority:4", "priority:0"])
    #expect(all.map(\.issues.count) == [0, 1, 1, 0, 0])
}

// MARK: VIEW-08 delete view

@MainActor
@Test func deletingAViewRemovesItAndQueuesOneDelete() throws {
    let ws = try viewsFixture()
    ws.deleteView("v1")
    #expect(ws.views["v1"] == nil)
    #expect(ws.views["v2"] != nil)
    let out = ws.store.outbox()
    #expect(out.count == 1)
    #expect(out.first?.entity == "views" && out.first?.id == "v1" && out.first?.kind == "delete")
}

// MARK: NAV-11 team projects

@MainActor
@Test func teamProjectsListOnlyThatTeamsLiveProjects() throws {
    let ws = try viewsFixture()
    #expect(ws.projects(team: "t1").map(\.id) == ["p-core", "p-both"], "shared projects show in both teams; deleted ones in neither")
    #expect(ws.projects(team: "t2").map(\.id) == ["p-both", "p-mob"])
    #expect(ws.projects(team: "nope").isEmpty)
    #expect(ws.sortedProjects.map(\.id) == ["p-core", "p-both", "p-mob"])
}

// MARK: toggleLabel callers (issue menu, command menu, automation)

@MainActor
@Test func toggleLabelKeepsWorkingForItsCallers() throws {
    let ws = try viewsFixture()
    // One issue: on, then off, as before.
    ws.toggleLabel(["m1"], "bug")
    #expect(ws.issues["m1"]?.labelIds == ["app", "bug"])
    ws.toggleLabel(["m1"], "bug")
    #expect(ws.issues["m1"]?.labelIds == ["app"])
    // A mixed selection turns it on for all (the old per-issue flip took it off i1).
    ws.toggleLabel(["i1", "m1"], "bug")
    #expect(ws.issues["i1"]?.labelIds == ["bug"])
    #expect(ws.issues["m1"]?.labelIds == ["app", "bug"])
    // When every issue has it, off for all.
    ws.toggleLabel(["i1", "m1"], "bug")
    #expect(ws.issues["i1"]?.labelIds == [])
    #expect(ws.issues["m1"]?.labelIds == ["app"])
    // A team label is never put on another team's issue (the server would refuse it).
    ws.toggleLabel(["i1", "m1"], "eng")
    #expect(ws.issues["i1"]?.labelIds == ["eng"])
    #expect(ws.issues["m1"]?.labelIds == ["app"])
    // Unknown issues are skipped.
    ws.toggleLabel(["missing"], "bug")
    #expect(ws.issues["missing"] == nil)
}

@MainActor
@Test func emptyTeamSwimlanesStayInScopeAndRememberEachLayout() throws {
    let ws = try viewsFixture()
    var d = DisplayOptions(layout: .board, grouping: .priority)
    d.subGrouping = .team
    d.showEmptyGroups = true
    d.showEmptySubGroups = true
    let empty = FilterCondition(.title, .contains, ["no such issue"])
    let onlyCore = ViewFilter(conditions: [empty, FilterCondition(.team, .in, ["t1"])])
    let sections = ws.sections(IssueFilter(), view: onlyCore, display: d)
    #expect(sections.count == 5)
    #expect(sections.allSatisfy { $0.lanes.map(\.id) == ["team:t1"] })
    var either = ViewFilter(match: .any, conditions: [FilterCondition(.team, .notIn, ["t2"]), empty])
    #expect(ws.swimlanes(ws.sections(IssueFilter(), view: ViewFilter(conditions: [empty], groups: [either]), display: d)).count == 2)
    either.match = .all
    #expect(ws.swimlanes(ws.sections(IssueFilter(), view: either, display: d)).map(\.id) == ["team:t1"])
    d.showEmptySubGroups = false
    #expect(ws.sections(IssueFilter(), view: onlyCore, display: d).allSatisfy { $0.lanes.isEmpty })
    d.layout = .list
    #expect(!d.showEmptyGroups && !d.showEmptySubGroups)
    d.showEmptySubGroups = true
    var copy = try #require(ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(d)))
    #expect(copy == d)
    copy.layout = .board
    #expect(copy.showEmptyGroups && !copy.showEmptySubGroups)
    let legacy = try #require(ViewJSON.decode(DisplayOptions.self, #"{"layout":"board","showEmptyGroups":true}"#))
    #expect(legacy.showEmptyGroups && legacy.showEmptySubGroups)
}
