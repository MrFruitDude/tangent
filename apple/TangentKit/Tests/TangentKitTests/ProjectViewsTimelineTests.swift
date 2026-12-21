import Foundation
import Testing
@testable import TangentKit

// VIEW-02/03 project and initiative views, VIEW-52 grouping, VIEW-53 ordering, VIEW-54 the
// completed window, VIEW-28..31 the timeline's scale, bars, header and cycle bands
// (`ProjectViewOptions.swift`, `ProjectViews.swift`, `Workspace+ProjectProperties.swift`).

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

private func at(_ s: String) -> Date { Dates.parse(s)! }

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Ola Berg"], ["id": "u3", "name": "Ari Lund"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"], ["id": "t2", "key": "APP", "name": "Apps"]],
        "projects": [
            ["id": "p1", "name": "Sync", "status": "started", "team_ids": ["t1"], "lead_id": "u1", "member_ids": ["u2", "u3"], "priority": 2,
             "start_date": "2027-01-04", "target_date": "2027-03-31", "target_date_resolution": "quarter", "health": "on_track", "sort_order": 3,
             "created_at": "2026-10-01T00:00:00.000Z", "updated_at": "2026-12-05T00:00:00.000Z"],
            ["id": "p2", "name": "Docs", "status": "planned", "team_ids": ["t1", "t2"], "lead_id": "u2", "member_ids": ["u3"], "priority": 0,
             "start_date": "2027-02-01", "start_date_resolution": "month", "health": "at_risk", "sort_order": 2,
             "created_at": "2026-11-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
            ["id": "p3", "name": "Beta", "status": "completed", "team_ids": ["t2"], "priority": 1, "sort_order": 1,
             "completed_at": "2026-12-03T00:00:00.000Z", "created_at": "2026-09-01T00:00:00.000Z", "updated_at": "2026-12-03T00:00:00.000Z"],
            ["id": "p4", "name": "Old", "status": "canceled", "team_ids": ["t2"], "priority": 4, "sort_order": 4,
             "canceled_at": "2026-10-01T00:00:00.000Z", "created_at": "2026-08-01T00:00:00.000Z", "updated_at": "2026-10-01T00:00:00.000Z"],
        ],
        "initiatives": [
            ["id": "i1", "name": "Ship apps", "status": "active", "priority": 1, "owner_id": "u1", "target_date": "2027-03-31", "target_date_resolution": "quarter",
             "health": "at_risk", "sort_order": 2, "created_at": "2026-10-01T00:00:00.000Z", "updated_at": "2026-12-06T00:00:00.000Z"],
            ["id": "i2", "name": "Mobile", "status": "planned", "priority": 3, "parent_id": "i1", "sort_order": 1,
             "created_at": "2026-11-01T00:00:00.000Z", "updated_at": "2026-11-02T00:00:00.000Z"],
            ["id": "i3", "name": "Community", "status": "done", "priority": 0, "owner_id": "u2", "sort_order": 3, "created_at": "2026-09-01T00:00:00.000Z"],
        ],
        "initiative_projects": [["id": "l1", "initiative_id": "i2", "project_id": "p1", "sort_order": 1]],
        "cycles": [
            ["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-12-28T00:00:00.000Z", "ends_at": "2027-01-11T00:00:00.000Z"],
            ["id": "c2", "team_id": "t1", "number": 2, "starts_at": "2027-01-11T00:00:00.000Z", "ends_at": "2027-01-25T00:00:00.000Z"],
            ["id": "c9", "team_id": "t1", "number": 9, "starts_at": "2026-01-01T00:00:00.000Z", "ends_at": "2026-01-15T00:00:00.000Z"],
            ["id": "x1", "team_id": "t2", "number": 1, "starts_at": "2027-01-04T00:00:00.000Z", "ends_at": "2027-01-18T00:00:00.000Z"],
        ],
        "views": [
            ["id": "iv", "name": "Active goals", "kind": "initiatives", "shared": true, "owner_id": "u1",
             "filters": ["match": "all", "conditions": [["field": "initiativeStatus", "op": "in", "values": ["active", "planned"]]]],
             "display": ["grouping": "lead", "ordering": "priority"]],
        ],
    ], seq: 1)
    return ws
}

private func titles(_ groups: [ProjectGroup]) -> [String] { groups.map { "\($0.title): " + $0.projects.map(\.name).joined(separator: ",") } }

// MARK: VIEW-52 grouping

@MainActor
@Test func projectGroupingByLeadMemberHealthDatesInitiativeAndTeam() throws {
    let ws = try fixture()
    let list = ws.orderProjects(ws.sortedProjects, by: .manual)
    #expect(list.map(\.name) == ["Old", "Sync", "Docs", "Beta"])
    #expect(titles(ws.projectGroups(list, by: .lead)) == ["Maya Chen: Sync", "Ola Berg: Docs", "No lead: Old,Beta"])
    #expect(titles(ws.projectGroups(list, by: .member)) == ["Ari Lund: Sync,Docs", "Ola Berg: Sync", "No members: Old,Beta"],
            "a project sits in each of its members' groups")
    #expect(titles(ws.projectGroups(list, by: .health)) == ["On track: Sync", "At risk: Docs", "No update: Old,Beta"])
    #expect(titles(ws.projectGroups(list, by: .start)) == ["Jan 2027: Sync", "Feb 2027: Docs", "No start date: Old,Beta"])
    #expect(titles(ws.projectGroups(list, by: .target)) == ["Q1 2027: Sync", "No target date: Old,Docs,Beta"])
    #expect(titles(ws.projectGroups(list, by: .initiative)) == ["Mobile: Sync", "No initiative: Old,Docs,Beta"])
    #expect(titles(ws.projectGroups(list, by: .team)) == ["Apps: Old,Docs,Beta", "Core: Sync,Docs"])
    #expect(titles(ws.projectGroups(list, by: .status)) == ["Planned: Docs", "In Progress: Sync", "Completed: Beta", "Canceled: Old"])
    #expect(ws.projectGroups(list, by: .lead).first?.value == "u1")
}

// MARK: VIEW-53 ordering, VIEW-54 completed window

@MainActor
@Test func projectOrderingByStatusPriorityUpdatedCreatedAndReverse() throws {
    let ws = try fixture()
    let all = ws.sortedProjects
    #expect(ws.orderProjects(all, by: .status).map(\.name) == ["Docs", "Sync", "Beta", "Old"])
    #expect(ws.orderProjects(all, by: .priority).map(\.name) == ["Beta", "Sync", "Old", "Docs"], "urgent first, no priority last")
    #expect(ws.orderProjects(all, by: .updated).map(\.name) == ["Sync", "Beta", "Docs", "Old"])
    #expect(ws.orderProjects(all, by: .created).map(\.name) == ["Docs", "Sync", "Beta", "Old"])
    #expect(ws.orderProjects(all, by: .created, reverse: true).map(\.name) == ["Old", "Beta", "Sync", "Docs"])
    #expect(ws.orderProjects(all, by: .manual, reverse: true).map(\.name) == ws.orderProjects(all, by: .manual).map(\.name),
            "manual order is never reversed")
}

@MainActor
@Test func completedWindowKeepsRecentlyFinishedProjects() throws {
    let ws = try fixture()
    let all = ws.orderProjects(ws.sortedProjects, by: .manual)
    let now = at("2026-12-08T12:00:00.000Z")
    #expect(ws.projects(all, completed: .all, now: now).map(\.name) == ["Old", "Sync", "Docs", "Beta"])
    #expect(ws.projects(all, completed: .pastWeek, now: now).map(\.name) == ["Sync", "Docs", "Beta"], "Beta finished 5 days ago")
    #expect(ws.projects(all, completed: .pastMonth, now: now).map(\.name) == ["Sync", "Docs", "Beta"])
    #expect(ws.projects(all, completed: .pastYear, now: now).map(\.name) == ["Old", "Sync", "Docs", "Beta"])
    #expect(ws.projects(all, completed: .none, now: now).map(\.name) == ["Sync", "Docs"])
    #expect(ws.projects(all, completed: .pastWeek, now: at("2026-12-20T00:00:00.000Z")).map(\.name) == ["Sync", "Docs"])
}

@MainActor
@Test func displayRoundTripsAndInitiativeFilterSeesParents() throws {
    let ws = try fixture()
    let d = ProjectViewDisplay(grouping: "lead", layout: "timeline", ordering: "created", reverse: true, completed: "pastMonth",
                               timelineZoom: "quarter", timelineProperties: ["lead", "health"], cycleTeamId: "t1")
    #expect(ViewJSON.decode(ProjectViewDisplay.self, ViewJSON.encode(d)) == d)
    #expect(ViewJSON.decode(ProjectViewDisplay.self, #"{"grouping":"status","sharedBeforePin":true}"#)?.grouping == "status", "older views still decode")
    // Sync is in Mobile, which sits under Ship apps: a filter on either finds it.
    #expect(ws.initiativeIds(ofProject: "p1") == ["i1", "i2"])
    let f = ProjectFilter(conditions: [ProjectCondition(.initiative, .in, ["i1"])])
    #expect(ws.projects(ws.sortedProjects, matching: f).map(\.name) == ["Sync"])
    #expect(ws.projects(ws.sortedProjects, matching: ProjectFilter(conditions: [ProjectCondition(.initiative, .empty)])).count == 3)
}

// MARK: VIEW-03 initiative views

@MainActor
@Test func initiativeViewsFilterGroupAndOrder() throws {
    let ws = try fixture()
    #expect(ws.initiativeViews.map(\.id) == ["iv"])
    let listed = ws.initiatives(Array(ws.initiatives.values), matching: "iv")
    #expect(Set(listed.map(\.name)) == ["Ship apps", "Mobile"])
    let ordered = ws.orderInitiatives(listed, by: .priority)
    #expect(ordered.map(\.name) == ["Ship apps", "Mobile"])
    #expect(ws.initiativeGroups(ordered, by: .lead).map { "\($0.title): \($0.initiatives.map(\.name).joined(separator: ","))" } == ["Maya Chen: Ship apps", "No owner: Mobile"])
    let all = ws.orderInitiatives(Array(ws.initiatives.values), by: .created, reverse: true)
    #expect(all.map(\.name) == ["Community", "Ship apps", "Mobile"])
    #expect(ws.initiativeGroups(all, by: .health).map(\.title) == ["At risk", "No update"])
    #expect(ws.initiativeGroups(all, by: .target).map(\.title) == ["Q1 2027", "No target date"])
    #expect(ws.initiativeGroups(all, by: .status).map(\.title) == ["Planned", "Active", "Completed"])
    #expect(ws.initiativeGroups(all, by: .initiative).map { "\($0.title): \($0.initiatives.map(\.name).joined(separator: ","))" } == ["Ship apps: Mobile", "No parent initiative: Community,Ship apps"])
    var f = InitiativeFilter()
    f.toggle(.owner, "u2")
    #expect(Array(ws.initiatives.values).filter(f.matches).map(\.name) == ["Community"])
    #expect(ViewJSON.decode(InitiativeFilter.self, ViewJSON.encode(f)) == f)
    // Saving one sends kind "initiatives".
    let id = ws.createInitiativeView(name: "Maya's", filter: f, display: ProjectViewDisplay(grouping: "health"))
    #expect(ws.views[id]?.kind == .initiatives)
}

// MARK: VIEW-28..31 timeline

@MainActor
@Test func timelineMapsDaysToXAtEachZoom() {
    let jan4 = at("2027-01-04T00:00:00.000Z")
    for zoom in TimelineZoom.allCases {
        let s = TimelineScale(zoom: zoom, covering: [jan4], today: jan4, calendar: utc)
        #expect(s.x(s.start) == 0)
        // One day further is one day width further; the mapping inverts.
        let d = utc.date(byAdding: .day, value: 10, to: jan4)!
        #expect(abs(s.x(d) - s.x(jan4) - 10 * zoom.dayWidth) < 0.0001)
        #expect(s.date(atX: s.x(d) + zoom.dayWidth / 2) == d)
        #expect(abs(s.x(d.addingTimeInterval(12 * 3600)) - s.x(d) - zoom.dayWidth / 2) < 0.0001, "noon is half a day in")
    }
    // Week zoom pads a week either side from Monday; month zoom a month before, two after.
    let week = TimelineScale(zoom: .week, covering: [jan4], today: jan4, calendar: utc)
    #expect(week.start == at("2026-12-28T00:00:00.000Z") && week.end == at("2027-01-25T00:00:00.000Z"))
    let month = TimelineScale(zoom: .month, covering: [jan4], today: jan4, calendar: utc)
    #expect(month.start == at("2026-12-01T00:00:00.000Z") && month.end == at("2027-04-01T00:00:00.000Z"))
    let quarter = TimelineScale(zoom: .quarter, covering: [jan4], today: jan4, calendar: utc)
    #expect(quarter.start == at("2026-10-01T00:00:00.000Z") && quarter.end == at("2027-10-01T00:00:00.000Z"))
    let year = TimelineScale(zoom: .year, covering: [jan4], today: jan4, calendar: utc)
    #expect(year.start == at("2026-01-01T00:00:00.000Z") && year.end == at("2030-01-01T00:00:00.000Z"))
    #expect(year.width == Double(utc.dateComponents([.day], from: year.start, to: year.end).day!) * TimelineZoom.year.dayWidth)
}

@MainActor
@Test func timelineBarsHeaderAndCycleBands() throws {
    let ws = try fixture()
    let jan4 = at("2027-01-04T00:00:00.000Z")
    let s = TimelineScale(zoom: .month, covering: [jan4, at("2027-03-31T00:00:00.000Z")], today: jan4, calendar: utc)
    // A bar runs from the start day to the end of the target day; one date alone is one day.
    let bar = try #require(s.bar(start: "2027-01-04", target: "2027-01-10"))
    #expect(bar.x == s.x(jan4) && bar.width == 7 * TimelineZoom.month.dayWidth)
    #expect(s.bar(start: nil, target: "2027-01-04")?.width == TimelineZoom.month.dayWidth)
    #expect(s.bar(start: nil, target: nil) == nil)
    // Month zoom: a labelled mark on each first of the month, small ones on Mondays.
    let ticks = s.ticks()
    #expect(ticks.filter(\.major).map(\.label) == ["December 2026", "January 2027", "February 2027", "March 2027", "April 2027", "May 2027"])
    #expect(ticks.first { !$0.major }?.label == "7", "Monday December 7")
    #expect(TimelineScale(zoom: .quarter, covering: [jan4], today: jan4, calendar: utc).ticks().filter(\.major).map(\.label) == ["Q4 2026", "Q1 2027", "Q2 2027", "Q3 2027"])
    #expect(TimelineScale(zoom: .week, covering: [jan4], today: jan4, calendar: utc).ticks().prefix(3).map(\.label) == ["Dec 28", "Tu 29", "We 30"])
    #expect(TimelineScale(zoom: .year, covering: [jan4], today: jan4, calendar: utc).ticks().prefix(5).map(\.label) == ["2026", "Q2", "Q3", "Q4", "2027"])
    // The chosen team's cycles in range become bands; the current one is marked.
    let bands = s.bands(ws.timelineCycles(team: "t1"), now: at("2027-01-12T00:00:00.000Z"))
    #expect(bands.map(\.label) == ["Cycle 1", "Cycle 2"], "Cycle 9 is out of range, Apps' cycles are another team's")
    #expect(bands.map(\.current) == [false, true])
    #expect(bands[0].x == s.x(at("2026-12-28T00:00:00.000Z")) && bands[0].width == 14 * TimelineZoom.month.dayWidth)
    #expect(ws.timelineCycles(team: nil).isEmpty)
}

// MARK: INBOX-27 project view notifications

@MainActor
@Test func projectViewNotificationsReadAsSentences() throws {
    let ws = try fixture()
    let entered = try #require(InboxNotification(row: ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "project_view_entered", "project_id": "p1",
                                                       "data": ["view_id": "pv", "view_name": "In progress", "fields": ["status"]], "created_at": "2027-01-04T00:00:00.000Z"]))
    #expect(entered.kind == .projectViewEntered && entered.kind.isProjectKind)
    #expect(ws.projectSentence(entered) == "moved Sync into “In progress”")
    let changed = try #require(InboxNotification(row: ["id": "n2", "user_id": "u1", "actor_id": "u2", "kind": "project_view_changed", "project_id": "p1",
                                                       "data": ["view_id": "pv", "view_name": "In progress", "fields": ["health", "lead_id", "target_date"]], "created_at": "2027-01-04T00:00:00.000Z"]))
    #expect(ws.projectSentence(changed) == "changed the health, lead and target date of Sync in “In progress”")
    #expect(NotificationKind.projectViewChanged.title == "Project changed in a view you follow")
}
