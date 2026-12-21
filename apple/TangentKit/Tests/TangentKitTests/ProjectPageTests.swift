import Foundation
import Testing
@testable import TangentKit

// PROJ-38/39/40: the weekly progress series, the predicted completion and the breakdown;
// PROJ-14/15: view tabs and the project filter (`ProjectGraph.swift`, `ProjectViews.swift`).

private let utc: Calendar = {
    var c = Calendar(identifier: .iso8601)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()

/// Monday 2026-11-02, 00:00 UTC.
private let week0 = Dates.parse("2026-11-02T00:00:00.000Z")!
private func day(_ n: Double) -> Date { week0.addingTimeInterval(n * 86_400) }

private func ev(_ id: String, _ d: Double, scope: Bool = true, est: Int? = nil, started: Bool = false, done: Bool = false, canceled: Bool = false) -> ProgressEvent {
    ProgressEvent(issueId: id, at: day(d), inScope: scope, estimate: est, started: started, completed: done, canceled: canceled)
}

// MARK: Weekly series

@Test func weeklySeriesReplaysScopeStartAndCompletionPerWeek() {
    let events = [
        ev("a", 0.5), ev("b", 1), ev("c", 2),
        ev("a", 3, started: true),               // week 0: 3 in scope, 1 started
        ev("a", 8, started: true, done: true),   // week 1: a done, d joins, b starts
        ev("d", 9), ev("b", 10, started: true),
        ev("c", 15, scope: false),               // week 2: c leaves, d is canceled
        ev("d", 16, canceled: true),
    ]
    let now = day(17.5)
    let weeks = ProjectGraph.weekly(events, now: now, calendar: utc)
    #expect(weeks.map(\.start) == [week0, day(7), day(14)])
    #expect(weeks.map(\.scope) == [3, 4, 2])
    #expect(weeks.map(\.started) == [1, 2, 2], "started includes completed work")
    #expect(weeks.map(\.completed) == [0, 1, 1])
    // Each full week is measured at its end; the current one at now.
    #expect(weeks[0].at == day(7))
    #expect(weeks[2].at == now)
}

@Test func weeklySeriesStartsAtTheProjectStartAndIgnoresTheFuture() {
    let events = [ev("a", 8), ev("a", 30, started: true)]
    let weeks = ProjectGraph.weekly(events, start: day(2), now: day(10), calendar: utc)
    #expect(weeks.count == 2)
    #expect(weeks[0].scope == 0, "nothing was in scope in the start week")
    #expect(weeks[1].scope == 1)
    #expect(weeks[1].started == 0, "an event after now is not counted")
    #expect(ProjectGraph.weekly([], now: day(3), calendar: utc).isEmpty)
}

@Test func weeklySeriesWeighsByEstimate() {
    let events = [ev("a", 0, est: 3), ev("b", 0, est: 5), ev("a", 2, est: 3, started: true, done: true), ev("b", 3, est: 8)]
    let weeks = ProjectGraph.weekly(events, now: day(5), calendar: utc) { Double($0.estimate ?? 0) }
    #expect(weeks.last?.scope == 11, "b's estimate changed from 5 to 8")
    #expect(weeks.last?.completed == 3)
}

// MARK: Prediction

@Test func predictionUsesTheAverageWeeklyPaceAndOneDeviationEitherSide() throws {
    // 20 issues in scope from day 0; completions per full week: 2, 4, 3 (mean 3, sd ~0.816).
    var events = (0..<20).map { ev("i\($0)", 0) }
    let done = [(0, 1.0), (1, 2.0), (2, 8.0), (3, 9.0), (4, 10.0), (5, 11.0), (6, 15.0), (7, 16.0), (8, 17.0)]
    for (i, d) in done { events.append(ev("i\(i)", d, started: true, done: true)) }
    let now = day(21)   // exactly the end of week 2
    let weeks = ProjectGraph.weekly(events, now: now, calendar: utc)
    let p = try #require(ProjectGraph.predict(weeks, now: now))
    #expect(p.weeks == 3)
    #expect(abs(p.velocity - 3) < 1e-9)
    #expect(p.remaining == 11)
    let sd = (2.0 / 3.0).squareRoot()
    let at = { (rate: Double) in now.addingTimeInterval(11 / rate * 7 * 86_400) }
    #expect(abs(p.likely.timeIntervalSince(at(3))) < 1)
    #expect(abs(p.optimistic.timeIntervalSince(at(3 + sd))) < 1)
    #expect(abs(p.pessimistic.timeIntervalSince(at(3 - sd))) < 1)
    #expect(p.optimistic < p.likely && p.likely < p.pessimistic)
}

@Test func predictionNeedsTwoFullWeeksOfWorkAndSomethingLeft() {
    var events = (0..<4).map { ev("i\($0)", 0) }
    events.append(ev("i0", 2, started: true, done: true))
    // One full week of work only.
    #expect(ProjectGraph.predict(ProjectGraph.weekly(events, now: day(10), calendar: utc), now: day(10)) == nil)
    // Two weeks, but no completions: no pace to project from.
    let idle = (0..<4).map { ev("i\($0)", 0) } + [ev("i0", 1, started: true)]
    #expect(ProjectGraph.predict(ProjectGraph.weekly(idle, now: day(15), calendar: utc), now: day(15)) == nil)
    // Everything done: nothing to predict.
    let finished = [ev("a", 0), ev("a", 3, started: true, done: true), ev("b", 0), ev("b", 9, started: true, done: true)]
    #expect(ProjectGraph.predict(ProjectGraph.weekly(finished, now: day(15), calendar: utc), now: day(15)) == nil)
}

@Test func predictionMeasuresFromTheFirstWeekOfWorkAndCapsTheSlowBound() throws {
    // Three idle weeks, then two weeks of 4 and 0 completions: mean 2, sd 2, slow bound 2/4.
    var events = (0..<10).map { ev("i\($0)", 0) }
    events.append(ev("i9", 21, started: true))
    for i in 0..<4 { events.append(ev("i\(i)", 22, started: true, done: true)) }
    let now = day(35)
    let p = try #require(ProjectGraph.predict(ProjectGraph.weekly(events, now: now, calendar: utc), now: now))
    #expect(p.weeks == 2, "the idle weeks before work began do not drag the pace down")
    #expect(abs(p.velocity - 2) < 1e-9)
    #expect(abs(p.pessimistic.timeIntervalSince(now.addingTimeInterval(6 / 0.5 * 7 * 86_400))) < 1)
}

@MainActor
@Test func eventsFromIssuesApproximateTheReplayOffline() throws {
    let ws = try pageFixture()
    let events = ProjectGraph.events(fromIssues: ws.issues(inProject: "p1"))
    #expect(events.filter { $0.issueId == "i1" }.map(\.completed) == [false, false, true])
    #expect(events == events.sorted { $0.at < $1.at })
}

// MARK: Breakdown

@MainActor
private func pageFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Ola Berg"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D", "is_group": false, "exclusive": false],
                   ["id": "ui", "name": "UI", "color": "#5E6AD2", "is_group": false, "exclusive": false]],
        "workflow_states": [
            ["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "doing", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "done", "team_id": "t1", "name": "Done", "type": "completed", "position": 3],
            ["id": "nope", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 4],
        ],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "lead_id": "u1", "priority": 1,
             "label_ids": ["pl"], "target_date": "2027-01-15", "health": "on_track", "sort_order": 2],
            ["id": "p2", "name": "Docs", "status": "planned", "team_ids": ["t1"], "priority": 3, "sort_order": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "A", "state_id": "done", "assignee_id": "u1", "label_ids": ["bug", "ui"], "project_id": "p1",
             "sort_order": 1, "created_at": "2026-11-02T10:00:00.000Z", "started_at": "2026-11-03T10:00:00.000Z", "completed_at": "2026-11-05T10:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "B", "state_id": "doing", "assignee_id": "u1", "label_ids": ["bug"], "project_id": "p1", "sort_order": 2],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "C", "state_id": "done", "assignee_id": "u2", "label_ids": [], "project_id": "p1", "sort_order": 3],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "D", "state_id": "todo", "label_ids": [], "project_id": "p1", "sort_order": 4],
            ["id": "i5", "team_id": "t1", "number": 5, "title": "E", "state_id": "nope", "assignee_id": "u2", "label_ids": ["bug"], "project_id": "p1", "sort_order": 5],
            ["id": "i6", "team_id": "t1", "number": 6, "title": "Elsewhere", "state_id": "done", "assignee_id": "u2", "label_ids": [], "sort_order": 6],
        ],
        "views": [
            ["id": "tab-a", "name": "Bugs", "kind": "issues", "project_id": "p1", "shared": true, "owner_id": "u2", "sort_order": 2,
             "filters": ["match": "all", "conditions": [["field": "label", "op": "in", "values": ["bug"]]]], "display": [:]],
            ["id": "tab-b", "name": "Mine", "kind": "issues", "project_id": "p1", "shared": true, "owner_id": "u1", "sort_order": 1,
             "filters": ["match": "all", "conditions": []], "display": [:]],
            ["id": "tab-old", "name": "Unordered", "kind": "issues", "project_id": "p1", "shared": true, "owner_id": "u1",
             "filters": ["match": "all", "conditions": []], "display": [:], "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "plain", "name": "Plain", "shared": true, "owner_id": "u1", "filters": ["match": "all", "conditions": []], "display": [:]],
            ["id": "pv-active", "name": "Active", "kind": "projects", "pinned": true, "shared": true, "owner_id": "u1", "sort_order": 1,
             "filters": ["match": "all", "conditions": [["field": "projectStatus", "op": "in", "values": ["started"]]]], "display": ["grouping": "status"]],
            ["id": "pv-draft", "name": "Unpinned", "kind": "projects", "shared": false, "owner_id": "u1",
             "filters": ["match": "all", "conditions": []], "display": [:]],
        ],
    ], seq: 1)
    return ws
}

@MainActor
@Test func breakdownSharesCompletionPerAssigneeAndLabelWithoutCanceledWork() throws {
    let ws = try pageFixture()
    let people = ws.progressBreakdown(project: "p1", by: .assignees)
    #expect(people.map(\.key) == ["u1", "u2", nil])
    #expect(people.map(\.done) == [1, 1, 0])
    #expect(people.map(\.total) == [2, 1, 1], "canceled E is not counted; i6 is outside the project")
    let labels = ws.progressBreakdown(project: "p1", by: .labels)
    #expect(labels.map(\.key) == ["bug", "ui", nil], "biggest first; issues without a label last")
    #expect(labels.map(\.done) == [1, 1, 1])
    #expect(labels.map(\.total) == [2, 1, 2])
    #expect(labels.first { $0.key == "ui" }?.fraction == 1)
}

// MARK: View tabs

@MainActor
@Test func projectTabsAreOrderedAndKeptOffTheViewsPage() throws {
    let ws = try pageFixture()
    #expect(ws.projectTabs("p1").map(\.id) == ["tab-b", "tab-a", "tab-old"], "by sort order; an unordered tab last")
    #expect(ws.views(team: nil).map(\.id) == ["plain"], "project tabs and project-list views have their own pages")
    #expect(ws.pinnedProjectViews.map(\.id) == ["pv-active"])
    #expect(ws.projectListViews.map(\.id) == ["pv-active", "pv-draft"])
}

@MainActor
@Test func movingATabWritesOnlyTheOrdersItNeeds() throws {
    let ws = try pageFixture()
    let before = ws.pendingCount
    ws.moveTab("tab-a", before: "tab-b")
    #expect(ws.projectTabs("p1").map(\.id) == ["tab-a", "tab-b", "tab-old"])
    #expect(ws.views["tab-a"]?.sortOrder == 0)
    // The unordered tab got its order as shown.
    #expect(ws.views["tab-old"]?.sortOrder == 2)
    #expect(ws.pendingCount == before + 2)
    ws.moveTab("tab-b", before: nil)
    #expect(ws.projectTabs("p1").map(\.id) == ["tab-a", "tab-old", "tab-b"])
}

@MainActor
@Test func savingATabOrAProjectViewSendsKindProjectAndPin() throws {
    let ws = try pageFixture()
    let id = ws.createProjectTab(projectId: "p1", name: "Done", filters: ViewJSON.encode(ViewFilter()), display: "{}")
    let v = try #require(ws.views[id])
    #expect(v.projectId == "p1" && v.kind == .issues && v.shared)
    #expect(ws.projectTabs("p1").map(\.id) == ["tab-b", "tab-a", id, "tab-old"], "after every ordered tab")
    let pv = ws.createProjectView(name: "Late", filter: ProjectFilter(conditions: [ProjectCondition(.targetDate, .before, ["2027-02-01"])]))
    #expect(ws.views[pv]?.kind == .projects && ws.views[pv]?.pinned == true)
    #expect(ws.pinnedProjectViews.map(\.id) == ["pv-active", pv])
    ws.setPinned(pv, false)
    #expect(ws.pinnedProjectViews.map(\.id) == ["pv-active"])
}

// MARK: Project filter

@MainActor
@Test func projectFilterMatchesStatusPeopleTeamsLabelsHealthDatesAndName() throws {
    let ws = try pageFixture()
    let all = ws.sortedProjects
    func names(_ f: ProjectFilter) -> [String] { all.filter(f.matches).map(\.name) }
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.projectStatus, .in, ["started"])])) == ["Sync engine"])
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.lead, .in, [nil])])) == ["Docs"], "no lead")
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.health, .empty)])) == ["Docs"])
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.label, .notIn, ["pl"])])) == ["Docs"])
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.team, .in, ["t1"]), ProjectCondition(.priority, .in, ["3"])])) == ["Docs"])
    #expect(names(ProjectFilter(match: .any, conditions: [ProjectCondition(.priority, .in, ["3"]), ProjectCondition(.targetDate, .before, ["2027-02-01"])])) == ["Sync engine", "Docs"])
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.targetDate, .after, ["2027-02-01"])])).isEmpty)
    #expect(names(ProjectFilter(conditions: [ProjectCondition(.name, .contains, ["SYNC"])])) == ["Sync engine"])
    #expect(ws.projects(all, matching: "pv-active").map(\.id) == ["p1"])
    // The stored JSON round-trips, and unknown conditions from a newer client are skipped.
    var f = ProjectFilter()
    f.toggle(.projectStatus, "started"); f.toggle(.projectStatus, "planned"); f.toggle(.projectStatus, "started")
    #expect(f.values(.projectStatus) == ["planned"])
    #expect(ViewJSON.decode(ProjectFilter.self, ViewJSON.encode(f)) == f)
    let newer = #"{"match":"all","conditions":[{"field":"blockedBy","op":"in","values":["x"]},{"field":"lead","op":"in","values":["u1"]}]}"#
    #expect(ViewJSON.decode(ProjectFilter.self, newer)?.conditions == [ProjectCondition(.lead, .in, ["u1"])])
}

@MainActor
@Test func projectTabsRespectPageScopeDuringCreationReorderAndUnpin() throws {
    let ws = try pageFixture()
    let planned = ProjectFilter(conditions: [ProjectCondition(.projectStatus, .in, ["planned"])])
    let a = ws.createProjectView(name: "Planning", teamId: "t1", filter: planned)
    let b = ws.createProjectView(name: "Roadmap", teamId: "t1", filter: ProjectFilter())
    #expect(ws.projectListTabs(teamId: "t1").map(\.id) == [a, b])
    #expect(ws.projectListTabs(teamId: "other").isEmpty)
    #expect(ws.pinnedProjectViews.map(\.id) == ["pv-active"])
    #expect(ws.teamTabs("t1").isEmpty)
    #expect(ws.projects(ws.sortedProjects, matching: a).map(\.id) == ["p2"])
    let prior = ws.pendingCount
    ws.moveTab(a, before: "pv-active")
    #expect(ws.pendingCount == prior)
    ws.moveTab(b, before: a)
    #expect(ws.projectListTabs(teamId: "t1").map(\.id) == [b, a])
    ws.setPinned(b, false)
    #expect(ws.projectListTabs(teamId: "t1").map(\.id) == [a])
    ws.setPinned(b, true)
    #expect(ws.projectListTabs(teamId: "t1").map(\.id) == [a, b])
    #expect(ws.pinnedProjectViews.map(\.id) == ["pv-active"])
}

@MainActor
@Test func personalTeamTabsRemainPrivateAcrossEditsAndStayOutOfSharedOrdering() throws {
    let ws = try pageFixture()
    let issue = ws.createView(name: "Queue", teamId: "t1", filters: "{}", display: "{}", shared: false)
    let plans = ws.createProjectView(name: "Plans", teamId: "t1", filter: ProjectFilter(), pinned: false)
    let publicTab = ws.createProjectView(name: "Public", teamId: "t1", filter: ProjectFilter())
    ws.setPersonalTeamTab(issue, true)
    ws.setPersonalTeamTab(plans, true)
    ws.updateView(issue, display: #"{"layout":"board"}"#)
    #expect(ws.personalTeamTabs("t1", kind: .issues).map(\.id) == [issue])
    #expect(ws.personalTeamTabs("t1", kind: .projects).map(\.id) == [plans])
    #expect(ws.personalTeamTabs("other", kind: .projects).isEmpty)
    #expect(ws.projectListTabs(teamId: "t1").map(\.id) == [publicTab])
    #expect(ws.teamTabs("t1").isEmpty)
    let count = ws.pendingCount
    ws.moveTab(plans, before: publicTab)
    ws.moveTab(publicTab, before: plans)
    ws.setPersonalTeamTab(publicTab, true)
    ws.meId = "u2"
    ws.setPersonalTeamTab(issue, false)
    #expect(ws.personalTeamTabs("t1", kind: .issues).isEmpty)
    #expect(ws.pendingCount == count)
    ws.meId = "u1"
    let copy = try #require(ws.duplicateView(issue))
    #expect(ws.views[copy]?.isPersonalTeamTab == false)
    ws.setPersonalTeamTab(issue, false)
    #expect(ws.views[issue]?.display.object?["layout"]?.string == "board")
    #expect(ws.views[issue]?.shared == false && ws.views[issue]?.pinned == false)
    ws.setPersonalTeamTab(issue, true)
    ws.updateView(issue, shared: true)
    ws.updateView(issue, shared: false)
    #expect(ws.views[issue]?.isPersonalTeamTab == false)
    ws.moveView(plans, toTeam: nil)
    #expect(ws.views[plans]?.display.object?["personalTeamTab"] == nil)
}
