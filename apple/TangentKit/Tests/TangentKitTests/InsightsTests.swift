import Foundation
import Testing
@testable import TangentKit

// INS-01 to INS-11 and AI-42: the Insights panel's datasets (`Insights.swift`).

private let utc: Calendar = {
    var c = Calendar(identifier: .iso8601)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()
private let day: TimeInterval = 86_400
private func at(_ s: String) -> Date { Dates.parse(s)! }
private let now = at("2026-12-07T12:00:00.000Z")

/// Core (t1) estimates in points. i1 and i2 are done, i3 is in progress, i4 is todo, i5 is
/// done and archived, i6 waits in triage. Maya and Ola are people, Scout is an agent.
@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D"], ["id": "u2", "name": "Ola Berg", "color": "#30A46C"],
                  ["id": "a1", "name": "Scout", "kind": "agent", "agent": ["teams": ["t1"]]]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 6, "estimates_enabled": true]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D"], ["id": "feat", "name": "Feature", "color": "#5E6AD2"]],
        "workflow_states": [
            ["id": "s-tri", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash on save", "state_id": "s-done", "priority": 2, "sort_order": 6, "estimate": 3,
             "label_ids": ["bug"], "assignee_id": "u1", "creator_id": "u1", "delegate_id": "a1",
             "created_at": "2026-11-01T00:00:00.000Z", "started_at": "2026-11-03T00:00:00.000Z", "completed_at": "2026-11-05T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board view", "state_id": "s-done", "priority": 1, "sort_order": 5, "estimate": 5,
             "label_ids": ["bug", "feat"], "assignee_id": "u2", "creator_id": "u2",
             "created_at": "2026-11-10T00:00:00.000Z", "started_at": "2026-11-11T00:00:00.000Z", "completed_at": "2026-11-21T00:00:00.000Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Offline banner", "state_id": "s-prog", "priority": 0, "sort_order": 4, "estimate": 2,
             "label_ids": [], "assignee_id": "u1", "creator_id": "u1",
             "created_at": "2026-11-20T00:00:00.000Z", "started_at": "2026-11-21T00:00:00.000Z"],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Widgets", "state_id": "s-todo", "priority": 3, "sort_order": 3,
             "label_ids": ["feat"], "creator_id": "u2", "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i5", "team_id": "t1", "number": 5, "title": "Old fix", "state_id": "s-done", "priority": 2, "sort_order": 2, "estimate": 1,
             "label_ids": [], "created_at": "2026-11-15T00:00:00.000Z", "started_at": "2026-11-15T12:00:00.000Z",
             "completed_at": "2026-11-16T00:00:00.000Z", "archived_at": "2026-11-30T00:00:00.000Z"],
            ["id": "i6", "team_id": "t1", "number": 6, "title": "Report from support", "state_id": "s-tri", "priority": 0, "sort_order": 1,
             "label_ids": [], "created_at": "2026-12-06T00:00:00.000Z"],
        ],
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

/// i1 came in through triage and spent a day there; i2 went straight to Todo.
private let history: StateHistory = [
    "i1": [StateStep(at: at("2026-11-01T00:00:00.000Z"), stateId: "s-tri"), StateStep(at: at("2026-11-02T00:00:00.000Z"), stateId: "s-todo"),
           StateStep(at: at("2026-11-03T00:00:00.000Z"), stateId: "s-prog"), StateStep(at: at("2026-11-05T00:00:00.000Z"), stateId: "s-done")],
    "i2": [StateStep(at: at("2026-11-10T00:00:00.000Z"), stateId: "s-todo"), StateStep(at: at("2026-11-11T00:00:00.000Z"), stateId: "s-prog"),
           StateStep(at: at("2026-11-21T00:00:00.000Z"), stateId: "s-done")],
]

@MainActor
private func result(_ ws: Workspace, _ spec: InsightSpec, view: ViewFilter = ViewFilter(), history: StateHistory = [:]) -> InsightResult {
    let issues = ws.insightIssues(IssueFilter(teamId: "t1"), view: view, spec: spec, now: now, timeZone: utc.timeZone)
    return ws.insights(issues, spec: spec, teamId: "t1", history: history, now: now, calendar: utc)
}

// MARK: INS-02 The view's filters define the dataset

@MainActor
@Test func theDatasetIsTheViewsFiltersWithToggles() throws {
    let ws = try fixture()
    let base = IssueFilter(teamId: "t1")
    func ids(_ spec: InsightSpec, _ view: ViewFilter = ViewFilter()) -> Set<String> {
        Set(ws.insightIssues(base, view: view, spec: spec, now: now, timeZone: utc.timeZone).map(\.id))
    }
    #expect(ids(InsightSpec()) == ["i1", "i2", "i3", "i4"], "archived and triage issues stay out, completed ones are in")
    #expect(ids(InsightSpec(), ViewFilter(conditions: [FilterCondition(.label, .in, ["bug"])])) == ["i1", "i2"], "the view's filters narrow it")
    #expect(ids(InsightSpec(), ViewFilter(conditions: [FilterCondition(.statusType, .in, ["started"])])) == ["i3"])
    #expect(ids(InsightSpec(), ViewFilter(conditions: [FilterCondition(.createdAt, .after, ["2026-11-15"])])) == ["i3", "i4"], "dates filter too")
    var archived = InsightSpec(); archived.includeArchived = true
    #expect(ids(archived) == ["i1", "i2", "i3", "i4", "i5"])
    var prioritized = InsightSpec(); prioritized.includeUnprioritized = false
    #expect(ids(prioritized) == ["i1", "i2", "i4"], "i3 has no priority")
    #expect(ids(InsightSpec(), ViewFilter(conditions: [FilterCondition(.statusType, .in, ["triage"])])) == ["i6"], "a view that asks for triage gets it")
}

// MARK: INS-03 Count and effort

@MainActor
@Test func countAndEffortTotalPerSlice() throws {
    let ws = try fixture()
    let count = result(ws, InsightSpec(measure: .issueCount, slice: .status))
    #expect(count.kind == .bars)
    #expect(count.slices.map(\.title) == ["Todo", "In Progress", "Done"])
    #expect(count.slices.map { count.sliceTotal($0.id).value } == [1, 1, 2])
    #expect(count.total == 4)
    let effort = result(ws, InsightSpec(measure: .effort, slice: .status))
    #expect(effort.slices.map { effort.sliceTotal($0.id).value } == [0, 2, 8], "i4 is unestimated")
    #expect(effort.total == 10)
}

// MARK: INS-05 Slice and segment

@MainActor
@Test func aSegmentBreaksEachSliceDown() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .status, segment: .assignee))
    #expect(r.segments.map(\.title) == ["Maya Chen", "Ola Berg", "No assignee"])
    #expect(r.cell("state:completed/Done", "assignee:u1")?.value == 1)
    #expect(r.cell("state:completed/Done", "assignee:u2")?.issueIds == ["i2"])
    #expect(r.cell("state:unstarted/Todo", "assignee:")?.issueIds == ["i4"])
    #expect(r.segmentTotal("assignee:u1").value == 2)
    // An issue with several labels counts under each.
    let labels = result(ws, InsightSpec(measure: .issueCount, slice: .label))
    #expect(labels.slices.map(\.title) == ["Bug", "Feature", "No label"])
    #expect(labels.slices.map { labels.sliceTotal($0.id).value } == [2, 2, 1])
    let priority = result(ws, InsightSpec(measure: .effort, slice: .priority, segment: .statusType))
    #expect(priority.slices.map(\.title) == ["Urgent", "High", "Medium", "No priority"])
    #expect(priority.cell("priority:2", "status_type:completed")?.value == 3)
    #expect(priority.segments.map(\.title) == ["Unstarted", "Started", "Completed"])
}

@MainActor
@Test func dateSlicesBucketByWeekMonthAndFiscalQuarter() throws {
    let ws = try fixture()
    let months = result(ws, InsightSpec(measure: .issueCount, slice: .createdMonth))
    #expect(months.slices.map(\.title) == ["Nov 2026", "Dec 2026"])
    #expect(months.slices.map { months.sliceTotal($0.id).value } == [3, 1])
    let weeks = result(ws, InsightSpec(measure: .issueCount, slice: .completedWeek))
    #expect(weeks.slices.map(\.title) == ["Week of Nov 2", "Week of Nov 16", "Not completed"])
    let saved = FuzzyDate.fiscalStartMonth
    defer { FuzzyDate.fiscalStartMonth = saved }
    FuzzyDate.fiscalStartMonth = 11
    let quarters = result(ws, InsightSpec(measure: .issueCount, slice: .createdQuarter))
    #expect(quarters.slices.map(\.title) == ["Q1 FY2027"], "a fiscal year starting in November puts Nov and Dec 2026 in Q1 FY2027")
}

// MARK: AI-42 Slice by delegate

@MainActor
@Test func insightsSliceByDelegate() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .delegate, segment: .assignee))
    #expect(r.slices.map(\.title) == ["Scout", "No delegate"])
    #expect(r.cell("delegate:a1", "assignee:u1")?.issueIds == ["i1"], "the person stays assignee while the agent works on it")
    #expect(r.sliceTotal("delegate:").value == 3)
    #expect(InsightDimension.segments.contains(.delegate))
}

// MARK: INS-04 Time-based measures

@MainActor
@Test func timeMeasuresPerIssue() throws {
    let ws = try fixture()
    func value(_ m: InsightMeasure, _ id: String, history h: StateHistory = [:]) -> TimeInterval? {
        ws.insightTime(ws.issues[id]!, m, history: h, now: now)?.value
    }
    #expect(value(.cycleTime, "i1") == 2 * day, "started → completed")
    #expect(value(.cycleTime, "i2") == 10 * day)
    #expect(value(.cycleTime, "i3") == nil, "not completed")
    #expect(value(.leadTime, "i1") == 4 * day, "created → completed")
    #expect(value(.leadTime, "i2") == 11 * day)
    #expect(value(.issueAge, "i3") == 17.5 * day, "created → now, open issues only")
    #expect(value(.issueAge, "i4") == 6.5 * day)
    #expect(value(.issueAge, "i1") == nil)
    #expect(value(.triageTime, "i1", history: history) == day, "a day in Triage, from the status history")
    #expect(value(.triageTime, "i2", history: history) == nil, "never in triage")
    #expect(value(.triageTime, "i1") == nil, "unknown without history")
    // Where each dot sits on a date axis: when it completed, or when it was created.
    #expect(ws.insightTime(ws.issues["i1"]!, .cycleTime, history: [:], now: now)?.at == at("2026-11-05T00:00:00.000Z"))
    #expect(ws.insightTime(ws.issues["i4"]!, .issueAge, history: [:], now: now)?.at == at("2026-12-01T00:00:00.000Z"))
    #expect(ws.insightTime(ws.issues["i1"]!, .triageTime, history: history, now: now)?.at == at("2026-11-02T00:00:00.000Z"))
}

@MainActor
@Test func timeMeasuresAreScatterPointsWithPercentiles() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .cycleTime, slice: .none, segment: .assignee))
    #expect(r.kind == .scatter)
    #expect(r.points.map(\.issueId).sorted() == ["i1", "i2"])
    #expect(r.points.first { $0.issueId == "i2" }?.segment == "assignee:u2")
    #expect(r.percentiles[50] == 6 * day, "the median of 2 and 10 days")
    #expect(r.percentiles[25] == 4 * day)
    #expect(r.percentiles[75] == 8 * day)
    #expect(abs((r.percentiles[95] ?? 0) - 9.6 * day) < 1)
    // A categorical slice puts each dot in its column; the table shows each cell's median.
    let lead = result(ws, InsightSpec(measure: .leadTime, slice: .assignee))
    #expect(lead.points.map(\.slice).sorted() == ["assignee:u1", "assignee:u2"])
    #expect(lead.sliceTotal("assignee:u2").value == 11 * day)
    #expect(lead.sliceTotal("assignee:u2").issueIds == ["i2"])
    let triage = result(ws, InsightSpec(measure: .triageTime, slice: .none), history: history)
    #expect(triage.points.map(\.issueId) == ["i1"])
}

@Test func percentilesInterpolateBetweenRanks() {
    #expect(Insights.percentile([1, 2, 3, 4], 50) == 2.5)
    #expect(Insights.percentile([4, 1, 3, 2], 25) == 1.75, "order does not matter")
    #expect(abs(Insights.percentile([1, 2, 3, 4], 95)! - 3.85) < 1e-9)
    #expect(Insights.percentile([1, 2, 3, 4], 75) == 3.25)
    #expect(Insights.percentile([7], 95) == 7)
    #expect(Insights.percentile([], 50) == nil)
    #expect(Insights.percentile([1, 2, 3], 100) == 3)
    #expect(Insights.percentile([1, 2, 3], 0) == 1)
}

@Test func durationsReadInHoursOrDays() {
    #expect(Insights.duration(3 * 3600) == "3h")
    #expect(Insights.duration(36 * 3600) == "1.5d")
    #expect(Insights.duration(10 * day) == "10d")
    #expect(Insights.duration(20 * 60) == "20m")
}

// MARK: INS-07 Percentile zoom

@MainActor
@Test func zoomingToAPercentileCapsTheYAxis() throws {
    let ws = try fixture()
    var spec = InsightSpec(measure: .cycleTime, slice: .none)
    #expect(result(ws, spec).yDomainTop == 10 * day, "the slowest issue sets the top without zoom")
    spec.zoom = 50
    #expect(result(ws, spec).yDomainTop == 6 * day)
}

// MARK: INS-08 Burn-up

@MainActor
@Test func burnUpReplaysEachIssuesStatusWeekByWeek() throws {
    let ws = try fixture()
    let spec = InsightSpec(measure: .issueCount, slice: .burnUpWeek, segment: .statusType)
    let r = result(ws, spec, history: history)
    #expect(r.kind == .burnUp)
    // Weeks from the first issue's week (Mon Oct 26) to now (week of Dec 7): 7 buckets.
    #expect(r.slices.count == 7)
    #expect(r.slices.first?.date == at("2026-10-26T00:00:00.000Z"))
    #expect(r.segments.map(\.title) == ["Completed", "Started", "Unstarted"], "done work at the bottom; only statuses something was in at a bucket's end")
    // End of week of Oct 26 (Nov 2): i1 was in Todo (it left triage on Nov 2 at midnight).
    let w0 = r.slices[0].id
    #expect(r.cell(w0, "status_type:unstarted")?.issueIds == ["i1"])
    // End of week of Nov 2 (Nov 9): i1 done.
    #expect(r.cell(r.slices[1].id, "status_type:completed")?.issueIds == ["i1"])
    // End of week of Nov 9 (Nov 16): i1 done, i2 started.
    #expect(r.cell(r.slices[2].id, "status_type:started")?.issueIds == ["i2"])
    // The current week is measured now: i1, i2 done, i3 started (from its timestamps), i4 todo.
    let last = r.slices[6].id
    #expect(r.cell(last, "status_type:completed")?.value == 2)
    #expect(r.cell(last, "status_type:started")?.issueIds == ["i3"])
    #expect(r.cell(last, "status_type:unstarted")?.issueIds == ["i4"])
    #expect(r.sliceTotal(last).value == 4, "cumulative: every issue created by then")
    // Weighted by estimate.
    let effort = result(ws, InsightSpec(measure: .effort, slice: .burnUpWeek, segment: .statusType), history: history)
    #expect(effort.cell(effort.slices[6].id, "status_type:completed")?.value == 8)
}

@MainActor
@Test func burnUpMonthlyAndByStatusName() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .burnUpMonth, segment: .status), history: history)
    #expect(r.slices.map(\.title) == ["Nov 2026", "Dec 2026"])
    #expect(r.segments.map(\.title) == ["Done", "In Progress", "Todo"])
    #expect(r.cell(r.slices[0].id, "state:completed/Done")?.issueIds == ["i1", "i2"], "Nov measured at its end")
    // Burn-up always splits by status: another segment falls back to status categories.
    let other = result(ws, InsightSpec(measure: .issueCount, slice: .burnUpMonth, segment: .assignee), history: history)
    #expect(other.segments.first?.id.hasPrefix("status_type:") == true)
}

// MARK: INS-06 / INS-09 Picks: bars, cells, rows and columns

@MainActor
@Test func pickingABarRowColumnOrCellNamesItsIssues() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .status, segment: .assignee))
    let bar = r.pick(slice: "state:completed/Done", segment: nil)
    #expect(bar?.issueIds == ["i1", "i2"])
    #expect(bar?.title == "Status: Done")
    #expect(r.pick(slice: "state:completed/Done", segment: "assignee:u2")?.issueIds == ["i2"])
    #expect(r.pick(slice: "state:completed/Done", segment: "assignee:u2")?.title == "Status: Done · Assignee: Ola Berg")
    let column = r.pick(slice: nil, segment: "assignee:u1")
    #expect(column?.issueIds == ["i1", "i3"])
    #expect(r.pick(slice: "nope", segment: nil) == nil)
    #expect(r.pick(slice: "state:unstarted/Todo", segment: "assignee:u1") == nil, "an empty cell picks nothing")
    // Narrowing sections to a pick keeps groups that still have issues.
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: DisplayOptions(grouping: .status), now: now)
    let narrowed = InsightPick.narrow(sections, to: column)
    #expect(narrowed.flatMap(\.issues).map(\.id).sorted() == ["i1", "i3"])
    #expect(InsightPick.narrow(sections, to: nil) == sections)
}

@MainActor
@Test func hoverSharesAreFractionsOfTheTotal() throws {
    let ws = try fixture()
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .status))
    #expect(r.share(r.sliceTotal("state:completed/Done").value) == 0.5)
}

// MARK: INS-10 Share and export

@Test func theInsightTravelsInTheViewLink() throws {
    var spec = InsightSpec(measure: .leadTime, slice: .assignee, segment: .label)
    spec.includeArchived = true
    spec.zoom = 75
    let link = ViewLink.withInsight("tangent://team/TNG/all", spec)
    #expect(link.hasPrefix("tangent://team/TNG/all?insight="))
    let back = InsightSpec.from(url: URL(string: link)!)
    #expect(back == spec)
    let withFilter = ViewLink.withInsight("tangent://view/v1?filter=%7B%7D", InsightSpec())
    #expect(withFilter.contains("?filter=%7B%7D&insight="))
    #expect(InsightSpec.from(url: URL(string: "tangent://view/v1")!) == nil)
    #expect(InsightSpec.from(url: URL(string: "tangent://view/v1?insight=garbage")!) == nil)
}

@MainActor
@Test func csvExportHasTheTableOrThePerIssueTimes() throws {
    let ws = try fixture()
    let bars = result(ws, InsightSpec(measure: .issueCount, slice: .status, segment: .assignee))
    let csv = bars.csv(ws)
    let lines = csv.components(separatedBy: "\r\n").filter { !$0.isEmpty }
    #expect(lines[0] == "Status,Maya Chen,Ola Berg,No assignee,Total")
    #expect(lines.contains("Done,1,1,0,2"))
    #expect(lines.count == 4)
    let scatter = result(ws, InsightSpec(measure: .cycleTime, slice: .assignee)).csv(ws)
    let rows = scatter.components(separatedBy: "\r\n").filter { !$0.isEmpty }
    #expect(rows[0] == "Issue,Title,Assignee,Cycle time (days)")
    #expect(rows.contains("TNG-2,Board view,Ola Berg,10.00"))
    #expect(InsightSpec(measure: .effort, slice: .label).fileName == "insight-effort-by-label.csv")
}

// MARK: ISS-50 Charts by template and by intake source

@MainActor
@Test func insightsSliceByTemplateAndSource() throws {
    let ws = try fixture()
    ws.apply(ops: [Op(seq: 2, entity: "templates", id: "tb", kind: "upsert", data: ["id": "tb", "name": "Bug report", "team_id": "t1", "kind": "standard"]),
                   Op(seq: 3, entity: "templates", id: "tf", kind: "upsert", data: ["id": "tf", "name": "Support intake", "team_id": "t1", "kind": "form"])])
    // i6 waits in triage and i5 is archived: both outside the default dataset.
    for (id, tpl, source) in [("i1", "tb", "link"), ("i2", "tb", "app"), ("i3", "tf", nil), ("i4", nil, "email")] as [(String, String?, String?)] {
        ws.overwriteLocal(entity: Issue.entity, id: id, ["template_id": .from(tpl), "source": .from(source)])
    }
    let r = result(ws, InsightSpec(measure: .issueCount, slice: .template, segment: .origin))
    #expect(r.slices.map(\.title) == ["Bug report", "Support intake", "No template"])
    #expect(r.sliceTotal("template:tb").value == 2)
    #expect(r.sliceTotal("template:").issueIds == ["i4"])
    #expect(r.segments.map(\.title) == ["Email", "In the app", "New-issue link", "Unknown source"])
    #expect(r.cell("template:tb", "origin:link")?.issueIds == ["i1"])
    #expect(r.cell("template:tf", "origin:")?.issueIds == ["i3"], "made before sources were recorded")
    #expect(InsightDimension.slices.contains(.template) && InsightDimension.segments.contains(.origin))
    #expect(InsightDimension.template.title == "Template" && InsightDimension.origin.title == "Source")
}
