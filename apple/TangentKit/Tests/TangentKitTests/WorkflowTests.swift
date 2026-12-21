import Foundation
import Testing
@testable import TangentKit

@MainActor
private func workflowFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"]],
        "teams": [
            ["id": "t1", "key": "TNG", "name": "Core", "estimates_enabled": 1, "estimate_scale": "fibonacci", "estimate_blank_as_one": 0],
            ["id": "t2", "key": "APP", "name": "Apps", "estimates_enabled": true, "estimate_scale": "tshirt", "estimate_extended": true,
             "estimate_blank_as_one": true, "default_state_id": "b-backlog"],
            ["id": "t3", "key": "OPS", "name": "Ops"],
        ],
        "workflow_states": [
            ["id": "a-backlog", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "a-icebox", "team_id": "t1", "name": "Icebox", "type": "backlog", "position": 1.5],
            ["id": "a-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "a-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "a-review", "team_id": "t1", "name": "In Review", "type": "started", "position": 4],
            ["id": "a-qa", "team_id": "t1", "name": "QA", "type": "started", "position": 5],
            ["id": "a-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 6],
            ["id": "a-cancel", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 7],
            ["id": "a-dup", "team_id": "t1", "name": "Duplicate", "type": "canceled", "position": 8, "locked": 1, "description": "Reserved"],
            ["id": "b-backlog", "team_id": "t2", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "b-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "c-todo", "team_id": "t3", "name": "Todo", "type": "unstarted", "position": 2],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "A", "state_id": "a-todo", "estimate": 3, "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "B", "state_id": "a-todo", "estimate": 5, "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "C", "state_id": "a-todo", "label_ids": []],
            ["id": "j1", "team_id": "t2", "number": 1, "title": "D", "state_id": "b-todo", "estimate": 3, "label_ids": []],
            ["id": "j2", "team_id": "t2", "number": 2, "title": "E", "state_id": "b-todo", "estimate": 13, "label_ids": []],
            ["id": "j3", "team_id": "t2", "number": 3, "title": "F", "state_id": "b-todo", "label_ids": []],
            ["id": "k1", "team_id": "t3", "number": 1, "title": "G", "state_id": "c-todo", "estimate": 8, "label_ids": []],
        ],
    ], seq: 10)
    return ws
}

@MainActor
@Test func estimateTotalsMapTShirtSizesAndCountBlanksWhenAsked() throws {
    let ws = try workflowFixture()
    let all = Array(ws.issues.values)
    let core = all.filter { $0.teamId == "t1" }, apps = all.filter { $0.teamId == "t2" }
    // Fibonacci: 3 + 5, the blank adds nothing.
    #expect(ws.estimateTotal(core) == 8)
    // T-shirt M (3) + XXL (13) + a blank counted as one.
    #expect(ws.estimateTotal(apps) == 17)
    #expect(ws.estimateLabel(ws.issues["j1"]!) == "M" && ws.estimateLabel(ws.issues["j2"]!) == "XXL")
    #expect(ws.estimateLabel(ws.issues["i1"]!, long: true) == "3 points")
    // A team without estimates adds nothing, even with a stored value.
    #expect(ws.estimateTotal(all) == 25)
    #expect(!ws.usesEstimates(all.filter { $0.teamId == "t3" }) && ws.usesEstimates(core))
    // Cycle and project progress in points: done against scope, canceled left out.
    ws.setState(["i2"], "a-done")
    ws.setState(["i3"], "a-cancel")
    let p = try #require(ws.pointProgress(core.compactMap { ws.issues[$0.id] }))
    #expect(p.done == 5 && p.total == 8)
    #expect(ws.pointProgress(all.filter { $0.teamId == "t3" }) == nil)
}

@MainActor
@Test func estimateScalesOfferTheirValues() throws {
    let ws = try workflowFixture()
    #expect(ws.estimateOptions(for: ["i1"])?.values == [1, 2, 3, 5, 8])
    #expect(ws.estimateOptions(for: ["j1"])?.values == [1, 2, 3, 5, 8, 13, 21], "extended range")
    #expect(ws.estimateOptions(for: ["k1"]) == nil, "estimates off")
    #expect(ws.estimateOptions(for: ["i1", "j1"]) == nil, "different scales")
    #expect(EstimateSettings(enabled: true, scale: .exponential, extendedRange: true, allowZero: true).values == [0, 1, 2, 4, 8, 16, 32, 64])
    #expect(EstimateSettings(enabled: true, scale: .linear).values == [1, 2, 3, 4, 5])
    #expect(EstimateScale.tshirt.preview(extended: true, zero: false) == "XS, S, M, L, XL, XXL, XXXL")
    // Setting checks the scale; nil clears.
    ws.setEstimate(["i3"], 4)
    #expect(ws.issues["i3"]?.estimate == nil, "4 is not Fibonacci")
    ws.setEstimate(["i3"], 2)
    #expect(ws.issues["i3"]?.estimate == 2)
    ws.setEstimate(["i3"], nil)
    #expect(ws.issues["i3"]?.estimate == nil)
    // Settings round-trip through the team row.
    ws.setEstimateSettings(team: "t3", EstimateSettings(enabled: true, scale: .linear, allowZero: true))
    #expect(ws.teams["t3"]?.estimates.values == [0, 1, 2, 3, 4, 5])
}

@Test func dueBadgeThresholds() throws {
    var cal = Calendar(identifier: .gregorian)
    cal.timeZone = TimeZone(identifier: "Europe/Zurich")!
    // 23:30 in Zurich on 8 December.
    let now = Dates.parse("2026-12-08T22:30:00.000Z")!
    func badge(_ d: String, closed: Bool = false) -> DueBadge? { DueBadge.make(dueDate: d, closed: closed, now: now, calendar: cal) }
    #expect(badge("2026-12-06")?.tone == .late && badge("2026-12-06")?.tooltip == "Overdue by 2 days")
    #expect(badge("2026-12-07")?.tooltip == "Overdue by 1 day")
    #expect(badge("2026-12-08")?.tone == .soon && badge("2026-12-08")?.tooltip == "Due today")
    #expect(badge("2026-12-09")?.tooltip == "Due tomorrow")
    #expect(badge("2026-12-15")?.tone == .soon && badge("2026-12-15")?.daysLeft == 7, "a week out is still soon")
    #expect(badge("2026-12-16")?.tone == .normal && badge("2026-12-16")?.tooltip == "Due in 8 days")
    #expect(badge("2026-12-06", closed: true)?.tone == .normal, "finished issues are never late")
    #expect(badge("2026-02-30") == nil && badge("soon") == nil)
    #expect(DueBadge.format(DueBadge.parseDay("2027-01-31", calendar: cal)!, calendar: cal) == "2027-01-31")
}

@MainActor
@Test func dueDatesSetAndClear() throws {
    let ws = try workflowFixture()
    ws.setDueDate(["i1", "i2"], "2026-12-24")
    #expect(ws.issues["i1"]?.dueDate == "2026-12-24" && ws.issues["i2"]?.dueDate == "2026-12-24")
    ws.setDueDate(["i1"], "24/12")
    #expect(ws.issues["i1"]?.dueDate == "2026-12-24", "not a date: ignored")
    ws.setDueDate(["i1"], nil)
    #expect(ws.issues["i1"]?.dueDate == nil)
}

@MainActor
@Test func defaultStatusAndLockedDuplicate() throws {
    let ws = try workflowFixture()
    #expect(ws.defaultState(team: "t1")?.id == "a-todo", "no setting: first unstarted")
    #expect(ws.defaultState(team: "t2")?.id == "b-backlog", "the team's choice")
    ws.setDefaultState(team: "t1", "a-icebox")
    #expect(ws.defaultState(team: "t1")?.id == "a-icebox")
    let id = ws.createIssue(teamId: "t1", title: "New")
    #expect(ws.issues[id]?.stateId == "a-icebox")
    ws.setDefaultState(team: "t1", "a-prog")
    #expect(ws.defaultState(team: "t1")?.id == "a-todo", "a started status is never the default")
    #expect(ws.defaultStateCandidates(team: "t1").map(\.name) == ["Backlog", "Icebox", "Todo"])
    // The Duplicate status is locked even though its category has two statuses.
    #expect(ws.states["a-dup"]?.locked == true && ws.states["a-dup"]?.description == "Reserved")
    #expect(!ws.canDeleteState("a-dup") && ws.canDeleteState("a-cancel"))
    ws.updateState("a-dup", name: "Dupe")
    #expect(ws.states["a-dup"]?.name == "Duplicate", "the reserved status keeps its name")
    ws.setStateDescription("a-todo", "  Ready to pick up ")
    #expect(ws.states["a-todo"]?.description == "Ready to pick up")
}

@MainActor
@Test func dragReorderStaysInItsCategory() throws {
    let ws = try workflowFixture()
    func started() -> [String] { ws.workflowStates("t1").filter { $0.type == .started }.map(\.name) }
    ws.reorderState("a-qa", before: "a-prog")
    #expect(started() == ["QA", "In Progress", "In Review"])
    ws.reorderState("a-prog", before: "a-review")
    #expect(started() == ["QA", "In Progress", "In Review"], "already there")
    ws.reorderState("a-qa", before: nil)
    #expect(started() == ["In Progress", "In Review", "QA"])
    ws.reorderState("a-review", before: "a-prog")
    #expect(started() == ["In Review", "In Progress", "QA"])
    ws.reorderState("a-qa", before: "a-todo")
    #expect(started() == ["In Review", "In Progress", "QA"], "another category's status is not a target")
    #expect(ws.workflowStates("t1").map(\.type.rawValue).first == "backlog")
    // Dropping onto a row: down lands after it, up lands before it.
    ws.dropState("a-review", onto: "a-qa")
    #expect(started() == ["In Progress", "QA", "In Review"])
    ws.dropState("a-review", onto: "a-prog")
    #expect(started() == ["In Review", "In Progress", "QA"])
    ws.dropState("a-review", onto: "a-todo")
    #expect(started() == ["In Review", "In Progress", "QA"], "not across categories")
}

@MainActor
@Test func copyingATeamCarriesEstimatesAndTheDefaultStatus() throws {
    let ws = try workflowFixture()
    let id = ws.createTeam(key: "NEW", name: "New", copying: "t2")
    #expect(ws.teams[id]?.estimates == ws.teams["t2"]?.estimates)
    let def = try #require(ws.teams[id]?.defaultStateId)
    #expect(ws.states[def]?.teamId == id && ws.states[def]?.name == "Backlog")
}

@Test func typedDueDates() throws {
    var cal = Calendar(identifier: .gregorian)
    cal.timeZone = TimeZone(identifier: "UTC")!
    let now = Dates.parse("2026-12-08T10:00:00.000Z")!
    func p(_ s: String) -> String? { DueBadge.parseInput(s, now: now, calendar: cal) }
    #expect(p("2026-12-24") == "2026-12-24")
    #expect(p("today") == "2026-12-08" && p("Tomorrow") == "2026-12-09")
    #expect(p("3") == "2026-12-11" && p("3d") == "2026-12-11" && p("in 5 days") == "2026-12-13")
    #expect(p("2w") == "2026-12-22" && p("in 2 weeks") == "2026-12-22")
    #expect(p("2026-13-01") == nil && p("soon") == nil && p("") == nil)
}

@Test func groupEstimateToggleRoundTripsWithTheView() throws {
    var d = DisplayOptions()
    #expect(!d.groupShowsEstimate)
    d.groupShowsEstimate = true
    let back = try #require(ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(d)))
    #expect(back.groupShowsEstimate)
    #expect(ViewJSON.decode(DisplayOptions.self, "{}")?.groupShowsEstimate == false, "older views default to counts")
}

@MainActor
@Test func draggingAStatusLandsOnTheRowItCovers() throws {
    let ws = try workflowFixture()
    func started() -> [WorkflowState] { ws.workflowStates("t1").filter { $0.type == .started } }
    // Rows are 44 points; past half a row the dragged status takes the next row's place.
    #expect(WorkflowDrag.targetIndex(from: 0, translation: 21, rowHeight: 44, count: 3) == 0)
    #expect(WorkflowDrag.targetIndex(from: 0, translation: 23, rowHeight: 44, count: 3) == 1)
    #expect(WorkflowDrag.targetIndex(from: 0, translation: 500, rowHeight: 44, count: 3) == 2, "stays in its category")
    #expect(WorkflowDrag.targetIndex(from: 2, translation: -500, rowHeight: 44, count: 3) == 0)
    // While dragging In Progress down two rows, the two below step up and it follows the pointer.
    #expect((0..<3).map { WorkflowDrag.offset(of: $0, dragging: 0, translation: 90, rowHeight: 44, count: 3) } == [90, -44, -44])
    #expect((0..<3).map { WorkflowDrag.offset(of: $0, dragging: 2, translation: -40, rowHeight: 44, count: 3) } == [0, 44, -40])
    // Letting go drops it on the covered row.
    let rows = started()
    let to = WorkflowDrag.targetIndex(from: 0, translation: 90, rowHeight: 44, count: rows.count)
    ws.dropState(rows[0].id, onto: rows[to].id)
    #expect(started().map(\.name) == ["In Review", "QA", "In Progress"])
    let back = started()
    ws.dropState(back[2].id, onto: back[WorkflowDrag.targetIndex(from: 2, translation: -88, rowHeight: 44, count: 3)].id)
    #expect(started().map(\.name) == ["In Progress", "In Review", "QA"])
}
