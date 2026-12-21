import Foundation
import Testing
@testable import TangentKit

// INS-12 to INS-17: dashboards and their tiles (`Dashboards.swift`).

private let utc: Calendar = {
    var c = Calendar(identifier: .iso8601)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()
private let now = Dates.parse("2026-12-07T12:00:00.000Z")!

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D", "role": "admin", "active": true],
                  ["id": "u2", "name": "Ola Berg", "color": "#30A46C", "role": "member", "active": true],
                  ["id": "u3", "name": "Gil Guest", "color": "#30A46C", "role": "guest", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 4], ["id": "t2", "key": "SEC", "name": "Secret", "issue_seq": 1, "private": true]],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t2", "user_id": "u1"], ["id": "m3", "team_id": "t1", "user_id": "u2"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash", "state_id": "s-done", "priority": 1, "sort_order": 3, "estimate": 3, "label_ids": [], "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board", "state_id": "s-todo", "priority": 2, "sort_order": 2, "label_ids": [], "created_at": "2026-11-02T00:00:00.000Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Widgets", "state_id": "s-todo", "priority": 2, "sort_order": 1, "label_ids": [], "created_at": "2026-11-03T00:00:00.000Z"],
        ],
        "dashboards": [
            ["id": "dw", "name": "Delivery", "owner_id": "u2", "filters": ["conditions": [["field": "priority", "op": "in", "values": ["1", "2"]]]], "filters_hidden": true,
             "refreshed_at": "2026-12-07T10:00:00.000Z", "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "dt", "name": "Core health", "owner_id": "u1", "team_id": "t1", "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "dp", "name": "My focus", "owner_id": "u1", "personal": true, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "dashboard_tiles": [
            ["id": "tile-a", "dashboard_id": "dw", "title": "", "format": "chart", "spec": ["measure": "count", "slice": "status"], "filters": [:], "sort_order": 1],
            ["id": "tile-b", "dashboard_id": "dw", "title": "Urgent", "format": "metric", "spec": ["measure": "count", "slice": "none"],
             "filters": ["conditions": [["field": "priority", "op": "in", "values": ["1"]]]], "sort_order": 0],
        ],
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func dashboardsAndTilesDecodeFromTheirRows() throws {
    let ws = try fixture()
    let d = try #require(ws.dashboards["dw"])
    #expect(d.place == .workspace && d.filtersHidden && d.ownerId == "u2")
    #expect(d.filters.conditions == [FilterCondition(.priority, .in, ["1", "2"])])
    #expect(ws.dashboards["dt"]?.place == .team("t1"))
    #expect(ws.dashboards["dp"]?.place == .personal)
    #expect(ws.tiles(of: "dw").map(\.id) == ["tile-b", "tile-a"], "in sort order")
    let a = try #require(ws.dashboardTiles["tile-a"])
    #expect(a.format == .chart && a.spec.slice == .status)
    #expect(a.displayTitle == "Issue count by status", "an untitled tile says what it measures")
    #expect(ws.dashboardTiles["tile-b"]?.format == .metric)
    #expect(ws.dashboardTiles["tile-b"]?.filters.conditions.first?.field == .priority)
}

@MainActor
@Test func theDashboardsTabGroupsWorkspaceTeamsAndPersonal() throws {
    let ws = try fixture()
    let sections = ws.dashboardSections(team: nil)
    #expect(sections.map(\.title) == ["Workspace", "Core", "Personal dashboards"])
    #expect(sections.map { $0.dashboards.map(\.id) } == [["dw"], ["dt"], ["dp"]])
    #expect(ws.dashboardSections(team: "t1").map { $0.dashboards.map(\.id) } == [["dt"]], "a team's Views page lists only its dashboards")
    ws.meId = "u2"
    #expect(!ws.dashboardSections(team: nil).contains { $0.id == "personal" }, "someone else's personal dashboard never lists")
    #expect(ws.placeName(ws.dashboards["dp"]!) == "Personal")
}

@MainActor
@Test func ownersAreReassignedToMembersWhoSeeThePlace() throws {
    let ws = try fixture()
    #expect(ws.mayReassign(ws.dashboards["dw"]!), "admins may")
    #expect(!ws.mayReassign(ws.dashboards["dp"]!), "a personal dashboard stays with its owner")
    ws.meId = "u2"
    #expect(ws.mayReassign(ws.dashboards["dw"]!), "the owner may")
    #expect(!ws.mayReassign(ws.dashboards["dt"]!))
    ws.meId = "u1"
    #expect(ws.dashboardOwnerCandidates(ws.dashboards["dw"]!).map(\.id) == ["u1", "u2"], "no guests")
    #expect(ws.dashboardPlaces == [.workspace, .team("t1"), .team("t2"), .personal])
}

@MainActor
@Test func aTileIsDrawnFromTheIssuesTheServerComputedNotTheWholeReplica() throws {
    let ws = try fixture()
    let data = DashboardData(computedAt: now, tiles: ["tile-a": ["i1", "i2"], "tile-b": ["i1"]])
    let a = ws.tileResult(ws.dashboardTiles["tile-a"]!, data: data, now: now, calendar: utc)
    #expect(a.issueCount == 2, "i3 is in the replica but not in the computed data (cached until refresh)")
    #expect(a.slices.map(\.title) == ["Todo", "Done"])
    let b = ws.tileResult(ws.dashboardTiles["tile-b"]!, data: data, now: now, calendar: utc)
    #expect(ws.tileMetric(b) == "1")
    #expect(ws.tileResult(ws.dashboardTiles["tile-a"]!, data: nil).issueCount == 0, "before the data arrives")

    // Drill-down: the whole tile, then one bar.
    let all = try #require(ws.drill(ws.dashboardTiles["tile-a"]!, result: a))
    #expect(Set(all.issueIds) == ["i1", "i2"] && all.title == "Issue count by status")
    let todo = try #require(a.slices.first { $0.title == "Todo" })
    let bar = try #require(ws.drill(ws.dashboardTiles["tile-a"]!, result: a, slice: todo.id))
    #expect(bar.issueIds == ["i2"])
    #expect(bar.title == "Issue count by status · Status: Todo")
}

@MainActor
@Test func addingAnInsightKeepsTheListsPlaceAsTileFilters() throws {
    let ws = try fixture()
    let view = ViewFilter(match: .any, conditions: [FilterCondition(.priority, .in, ["1"]), FilterCondition(.priority, .in, ["2"])])
    let f = ws.tileFilter(base: IssueFilter(teamId: "t1", scope: .active), view: view)
    #expect(f.match == .all)
    #expect(f.conditions == [FilterCondition(.team, .in, ["t1"]), FilterCondition(.statusType, .in, ["started", "unstarted"])])
    #expect(f.groups.first?.match == .any, "the view's own any-filter stays a group, so the team stays mandatory")
    #expect(ws.tileFilter(base: IssueFilter(), view: ViewFilter()).isEmpty)

    #expect(!ws.dashboardWritesPending("dw"))
    let id = ws.createDashboard(name: "New board", place: .team("t1"))
    #expect(ws.dashboardWritesPending(id), "its data waits until the server has the new dashboard")
    #expect(ws.dashboards[id]?.place == .team("t1"))
    #expect(ws.dashboards[id]?.ownerId == "u1")
    let tile = ws.addTile(to: id, spec: InsightSpec(measure: .effort, slice: .assignee), filters: f, format: .table)
    #expect(ws.dashboardTiles[tile]?.format == .table)
    #expect(ws.dashboardTiles[tile]?.spec.measure == .effort)
    #expect(ws.dashboardTiles[tile]?.filters == f)
    ws.moveDashboard(id, to: .personal)
    #expect(ws.dashboards[id]?.place == .personal)
    ws.setTileFormat(tile, .metric)
    #expect(ws.dashboardTiles[tile]?.format == .metric)
    ws.removeTile(tile)
    #expect(ws.dashboardTiles[tile] == nil)
}

// INS-18: the analytics feed's settings.

@Test func theAnalyticsFeedStatusReadsTheServersAnswer() throws {
    let json = """
    {"enabled": true, "include_projects": true, "issues": 28, "projects": 3,
     "urls": {"issues_csv": "http://x/api/analytics-feed/t/issues.csv", "projects_csv": "http://x/api/analytics-feed/t/projects.csv", "xlsx": "http://x/api/analytics-feed/t/workbook.xlsx"},
     "refreshed_at": "2026-12-09T10:04:00.000Z", "next_refresh_at": "2026-12-09T11:04:00.000Z"}
    """
    let s = try JSONDecoder().decode(AnalyticsFeedStatus.self, from: Data(json.utf8))
    #expect(s.enabled && s.urls?.xlsx.hasSuffix("workbook.xlsx") == true)
    #expect(s.summary() == "28 issues and 3 projects, refreshed 10:04 UTC; next refresh after 11:04 UTC if anything changed.")
    let off = try JSONDecoder().decode(AnalyticsFeedStatus.self, from: Data(#"{"enabled": false, "urls": null}"#.utf8))
    #expect(!off.enabled && off.urls == nil && off.summary().hasPrefix("Off."))
}
