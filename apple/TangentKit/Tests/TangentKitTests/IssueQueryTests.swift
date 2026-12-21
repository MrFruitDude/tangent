import Foundation
import Testing
@testable import TangentKit

@MainActor
private func queryFixture(extra: [String: [Row]] = [:]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: extra.merging([
        "users": [["id": "u1", "name": "Maya Chen", "email": "maya@example.com", "color": "#E5484D"],
                  ["id": "u2", "name": "Ola Berg", "color": "#30A46C"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 5],
                  ["id": "t2", "key": "MOB", "name": "Mobile", "issue_seq": 1]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D"], ["id": "feat", "name": "Feature", "color": "#5E6AD2"]],
        "workflow_states": [
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "m-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "m-prog", "team_id": "t2", "name": "In Progress", "type": "started", "position": 3],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync engine: résumé on reconnect", "state_id": "s-prog", "priority": 2,
             "sort_order": 4, "label_ids": ["bug"], "assignee_id": "u1", "due_date": "2026-12-01", "created_at": "2026-11-01T10:00:00Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board view", "state_id": "s-todo", "priority": 1, "sort_order": 3,
             "label_ids": ["feat", "bug"], "created_at": "2026-12-06T10:00:00Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Old finished work", "state_id": "s-done", "priority": 0, "sort_order": 2,
             "label_ids": [], "completed_at": "2026-10-01T10:00:00Z", "updated_at": "2026-10-01T10:00:00Z", "created_at": "2026-09-01T10:00:00Z"],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Child task", "state_id": "s-todo", "priority": 4, "sort_order": 1,
             "label_ids": [], "parent_id": "i2", "created_at": "2026-11-20T10:00:00Z"],
            ["id": "m1", "team_id": "t2", "number": 1, "title": "iOS widget", "state_id": "m-prog", "priority": 3, "sort_order": 5,
             "label_ids": [], "assignee_id": "u1"],
        ],
    ]) { a, _ in a }, seq: 1)
    ws.meId = "u1"
    return ws
}

private let now = RelativeDate.dayFormatter.date(from: "2026-12-07")!.addingTimeInterval(12 * 3600)

@MainActor
@Test func filterConditionsStackAndMatchNoValue() throws {
    let ws = try queryFixture()
    func ids(_ f: ViewFilter, team: String? = "t1") -> Set<String> {
        Set(ws.sections(IssueFilter(teamId: team), view: f, display: DisplayOptions(grouping: .none), now: now).flatMap { $0.issues.map(\.id) })
    }
    #expect(ids(ViewFilter(conditions: [FilterCondition(.priority, .in, ["1", "2"])])) == ["i1", "i2"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.label, .in, ["bug"]), FilterCondition(.priority, .in, ["1"])])) == ["i2"], "all conditions must hold")
    #expect(ids(ViewFilter(match: .any, conditions: [FilterCondition(.label, .in, ["feat"]), FilterCondition(.priority, .in, ["4"])])) == ["i2", "i4"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.assignee, .in, [nil])])) == ["i2", "i3", "i4"], "null means no assignee")
    #expect(ids(ViewFilter(conditions: [FilterCondition(.label, .empty)])) == ["i3", "i4"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.label, .notIn, ["bug"])])) == ["i3", "i4"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.title, .contains, ["BOARD"])])) == ["i2"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.parent, .in, ["i2"])])) == ["i4"])
    // Status by name matches across teams.
    #expect(ids(ViewFilter(conditions: [FilterCondition(.status, .in, ["In Progress"])]), team: nil) == ["i1", "m1"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.statusType, .in, ["unstarted"])])) == ["i2", "i4"])
}

@MainActor
@Test func dateFiltersUseRelativeDays() throws {
    let ws = try queryFixture()
    let overdue = ViewFilter(conditions: [FilterCondition(.dueDate, .before, ["P0D"])])
    #expect(ws.sections(IssueFilter(teamId: "t1"), view: overdue, display: DisplayOptions(grouping: .none), now: now).flatMap(\.issues).map(\.id) == ["i1"])
    let recent = ViewFilter(conditions: [FilterCondition(.createdAt, .after, ["-P7D"])])
    #expect(ws.sections(IssueFilter(teamId: "t1"), view: recent, display: DisplayOptions(grouping: .none), now: now).flatMap(\.issues).map(\.id) == ["i2"])
    #expect(RelativeDate.resolve("P2W", now: now) == Calendar.current.date(byAdding: .day, value: 14, to: Calendar.current.startOfDay(for: now)))
}

@MainActor
@Test func filterTogglesValuesAndRoundTripsJSON() throws {
    var f = ViewFilter()
    f.toggle(.priority, "1")
    f.toggle(.priority, "2")
    f.toggle(.assignee, nil)
    f.toggle(.priority, "1")
    #expect(f.values(.priority) == ["2"])
    let json = ViewJSON.encode(f)
    #expect(json.contains("\"values\":[null]"), "no value is written as null")
    #expect(ViewJSON.decode(ViewFilter.self, json) == f)
    f.toggle(.priority, "2")
    #expect(f.conditions.count == 1, "an emptied condition is dropped")
    // Missing keys fall back to defaults.
    #expect(ViewJSON.decode(DisplayOptions.self, #"{"layout":"board"}"#) == DisplayOptions(layout: .board))
}

@MainActor
@Test func groupingByEachProperty() throws {
    let ws = try queryFixture()
    let base = IssueFilter(teamId: "t1")
    func titles(_ g: IssueGrouping) -> [String] { ws.sections(base, display: DisplayOptions(grouping: g), now: now).map(\.title) }
    #expect(titles(.status) == ["In Progress", "Todo", "Done"])
    #expect(titles(.priority) == ["Urgent", "High", "Low", "No priority"])
    #expect(titles(.assignee) == ["Maya Chen", "No assignee"])
    #expect(titles(.label) == ["Bug", "Feature", "No label"])
    #expect(titles(.parent).first == "TNG-2 Board view")
    #expect(titles(.none) == ["All issues"])
    // Across teams, same-named states merge.
    let mine = ws.sections(IssueFilter(assigneeId: "u1"), display: DisplayOptions(grouping: .status), now: now)
    #expect(mine.map(\.title) == ["In Progress"])
    #expect(Set(mine[0].issues.map(\.id)) == ["i1", "m1"])
    #expect(ws.sections(IssueFilter(), display: DisplayOptions(grouping: .team), now: now).map(\.title) == ["Core", "Mobile"])
}

@MainActor
@Test func orderingCompletedWindowAndSubIssues() throws {
    let ws = try queryFixture()
    let base = IssueFilter(teamId: "t1")
    var d = DisplayOptions(grouping: .none, ordering: .priority)
    #expect(ws.sections(base, display: d, now: now)[0].issues.map(\.id) == ["i2", "i1", "i4", "i3"])
    d.ordering = .title
    #expect(ws.sections(base, display: d, now: now)[0].issues.map(\.id) == ["i2", "i4", "i3", "i1"])
    d.ordering = .dueDate
    #expect(ws.sections(base, display: d, now: now)[0].issues.first?.id == "i1", "issues with a due date first")
    d.completed = .pastWeek
    #expect(!ws.sections(base, display: d, now: now)[0].issues.contains { $0.id == "i3" }, "closed two months ago")
    d.completed = .none
    d.showSubIssues = false
    #expect(Set(ws.sections(base, display: d, now: now)[0].issues.map(\.id)) == ["i1", "i2"])
    d.showEmptyGroups = true
    d.grouping = .status
    #expect(ws.sections(base, display: d, now: now).map(\.title) == ["In Progress", "Todo", "Backlog"], "empty Backlog shown; closed hidden")
}

@MainActor
@Test func movingIntoSectionsSetsTheirValue() throws {
    let ws = try queryFixture()
    // Status across teams resolves to the issue's own team's state.
    ws.move(["i2", "m1"], to: .state(type: .started, name: "In Progress"))
    #expect(ws.issues["i2"]?.stateId == "s-prog")
    #expect(ws.issues["m1"]?.stateId == "m-prog")
    ws.move(["m1"], to: .state(type: .unstarted, name: "Todo"))
    #expect(ws.issues["m1"]?.stateId == "m-todo")
    ws.move(["i1"], to: .priority(.urgent))
    #expect(ws.issues["i1"]?.priority == .urgent)
    ws.move(["i1"], to: .assignee(nil))
    #expect(ws.issues["i1"]?.assigneeId == nil)
    // Labels: moving from Bug to Feature replaces Bug.
    ws.move(["i1"], to: .label("feat"), from: .label("bug"))
    #expect(ws.issues["i1"]?.labelIds == ["feat"])
    ws.move(["i1"], to: .label(nil), from: .label("feat"))
    #expect(ws.issues["i1"]?.labelIds == [])
    #expect(ws.fields(moving: ws.issues["i1"]!, to: .team("t2")) == nil, "no drag between teams")
}

@MainActor
@Test func dropPositionSetsManualOrder() throws {
    let ws = try queryFixture()
    let column = ws.sections(IssueFilter(teamId: "t1"), display: DisplayOptions(grouping: .none), now: now)[0].issues
    #expect(column.map(\.id) == ["i1", "i2", "i3", "i4"])
    ws.move(["i4"], to: .all, ordered: column, index: 1)   // between i1 and i2
    let after = ws.sections(IssueFilter(teamId: "t1"), display: DisplayOptions(grouping: .none), now: now)[0].issues
    #expect(after.map(\.id) == ["i1", "i4", "i2", "i3"])
    ws.move(["i3", "i2"], to: .all, ordered: after, index: 0)
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: DisplayOptions(grouping: .none), now: now)[0].issues.map(\.id) == ["i3", "i2", "i1", "i4"])
}

@MainActor
@Test func branchNameUsesHandleKeyAndTitle() throws {
    let ws = try queryFixture()
    #expect(ws.branchName(ws.issues["i1"]!) == "maya/tng-1-sync-engine-resume-on-reconnect")
    var long = ws.issues["i2"]!
    long.title = String(repeating: "word ", count: 30)
    let name = ws.branchName(long)
    #expect(name.count <= 60 && name.hasPrefix("maya/tng-2-word") && !name.hasSuffix("-"))
    ws.meId = "u2"
    #expect(ws.branchName(ws.issues["m1"]!) == "ola/mob-1-ios-widget")
}

@MainActor
@Test func projectsAndCyclesFilterGroupAndMove() throws {
    let ws = try queryFixture(extra: [
        "projects": [["id": "p1", "name": "Sync", "color": "#5E6AD2", "status": "started", "team_ids": ["t1"]]],
        "cycles": [["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-12-01T00:00:00Z", "ends_at": "2026-12-15T00:00:00Z"],
                   ["id": "c2", "team_id": "t1", "number": 2, "starts_at": "2026-12-15T00:00:00Z", "ends_at": "2026-12-29T00:00:00Z"],
                   ["id": "mc1", "team_id": "t2", "number": 1, "starts_at": "2026-12-01T00:00:00Z", "ends_at": "2026-12-15T00:00:00Z"]],
    ])
    ws.setProject(["i1", "i2"], "p1")
    ws.setCycle(["i1"], "c1")
    ws.setCycle(["i4"], "c2")

    func ids(_ f: ViewFilter) -> Set<String> {
        Set(ws.sections(IssueFilter(teamId: "t1"), view: f, display: DisplayOptions(grouping: .none), now: now).flatMap { $0.issues.map(\.id) })
    }
    #expect(ids(ViewFilter(conditions: [FilterCondition(.project, .in, ["p1"])])) == ["i1", "i2"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.cycle, .in, [nil])])) == ["i2", "i3"])
    #expect(ids(ViewFilter(conditions: [FilterCondition(.cycle, .in, ["c1", "c2"])])) == ["i1", "i4"])

    let byProject = ws.sections(IssueFilter(teamId: "t1"), view: ViewFilter(), display: { var d = DisplayOptions(grouping: .project); d.completed = .all; return d }(), now: now)
    #expect(byProject.map(\.title) == ["Sync", "No project"])
    #expect(Set(byProject[0].issues.map(\.id)) == ["i1", "i2"])

    // The current cycle comes before the upcoming one.
    let byCycle = ws.sections(IssueFilter(teamId: "t1"), view: ViewFilter(), display: { var d = DisplayOptions(grouping: .cycle); d.completed = .all; return d }(), now: now)
    #expect(byCycle.map(\.title) == ["Cycle 1", "Cycle 2", "No cycle"])
    var board = DisplayOptions(grouping: .priority)
    board.completed = .all
    board.subGrouping = .cycle
    let rollover = try #require(Dates.parse("2026-12-15T00:00:00.000Z"))
    for (date, expected) in [(rollover.addingTimeInterval(-1), ["Cycle 1", "Cycle 2", "No cycle"]),
                             (rollover, ["Cycle 2", "Cycle 1", "No cycle"])] {
        let columns = ws.sections(IssueFilter(teamId: "t1"), display: board, now: date)
        #expect(ws.swimlanes(columns).map(\.title) == expected)
    }

    // Moving into a cycle sets it; another team's cycle is refused.
    let i2 = ws.issues["i2"]!
    #expect(ws.fields(moving: i2, to: .cycle("c1")) == ["cycle_id": .string("c1")])
    #expect(ws.fields(moving: i2, to: .cycle("mc1")) == nil)
    #expect(ws.fields(moving: i2, to: .project(nil)) == ["project_id": .null])
}

@Test @MainActor func setParentRefusesLoops() throws {
    let ws = try queryFixture()
    // i4 is a child of i2: neither i2 nor i4 can become i2's parent.
    let candidates = Set(ws.parentCandidates(for: ["i2"]).map(\.id))
    #expect(!candidates.contains("i2") && !candidates.contains("i4"))
    #expect(candidates.contains("i1") && candidates.contains("m1"))
    #expect(ws.descendants(of: "i2") == ["i4"])
    ws.setParent(["i2"], "i4")
    #expect(ws.issues["i2"]?.parentId == nil)
    ws.setParent(["i1", "i3"], "i2")
    #expect(ws.subIssues(of: "i2").map(\.id).sorted() == ["i1", "i3", "i4"])
    #expect(ws.descendants(of: "i2") == ["i1", "i3", "i4"])
    ws.setParent(["i1"], nil)
    #expect(ws.issues["i1"]?.parentId == nil)
}

@Test @MainActor func teamSetupCopiesAndStatesEdit() throws {
    let ws = try queryFixture()
    ws.setPRRule(team: "t1", stage: "merged", stateId: "s-done")
    ws.setPRRule(team: "t1", stage: "draft", stateId: nil)
    #expect(ws.teams["t1"]?.githubPRStates["merged"] == .some("s-done"))
    #expect(ws.teams["t1"]?.githubPRStates["draft"] == .some(nil))
    ws.setPRRule(team: "t1", stage: "merged", stateId: nil, useDefault: true)
    #expect(ws.teams["t1"]?.githubPRStates["merged"] == nil)
    ws.setPRRule(team: "t1", stage: "open", stateId: "s-prog")

    // A copied team gets its own states, in the same order, and rules pointing at them.
    let copy = ws.createTeam(key: "ops", name: "Ops", copying: "t1")
    let states = ws.teamStates(copy)
    #expect(states.map(\.name) == ws.teamStates("t1").map(\.name))
    #expect(Set(states.map(\.id)).isDisjoint(with: ws.teamStates("t1").map(\.id)))
    let openRule = ws.teams[copy]?.githubPRStates["open"] ?? nil
    #expect(openRule.flatMap { ws.states[$0] }?.name == "In Progress")
    #expect(openRule.flatMap { ws.states[$0] }?.teamId == copy)

    // New states land last in their category; the last state of a category stays.
    let review = ws.createState(team: "t1", name: "In Review", type: .started)
    #expect(ws.workflowStates("t1").map(\.name) == ["Backlog", "Todo", "In Progress", "In Review", "Done"])
    ws.moveState(review, by: -1)
    #expect(ws.workflowStates("t1").map(\.name) == ["Backlog", "Todo", "In Review", "In Progress", "Done"])
    #expect(!ws.canDeleteState("s-done"))
    ws.deleteState("s-prog", moveTo: review)
    #expect(ws.states["s-prog"] == nil && ws.issues["i1"]?.stateId == review)
    // The "open" rule pointed at the deleted state; it follows the issues.
    #expect(ws.teams["t1"]?.githubPRStates["open"] == .some(review))
}

@Test @MainActor func historyEntriesReadAsSentences() throws {
    let ws = try queryFixture()
    func e(_ field: String, _ from: JSON?, _ to: JSON?, by actor: String = "u2") -> String? {
        ws.describe(HistoryEntry(kind: "changed", at: "2026-11-02T10:00:00.000Z", actorId: actor, field: field, from: from, to: to))
    }
    #expect(e("state_id", .string("s-todo"), .string("s-prog")) == "changed status from Todo to In Progress")
    #expect(e("state_id", .string("gone"), .string("s-done")) == "changed status from a deleted status to Done")
    #expect(e("assignee_id", .null, .string("u2")) == "self-assigned the issue")
    #expect(e("assignee_id", .null, .string("u1")) == "assigned to Maya Chen")
    #expect(e("assignee_id", .string("u1"), .null) == "unassigned Maya Chen")
    #expect(e("priority", .number(0), .number(2)) == "set priority to High")
    #expect(e("priority", .number(2), .number(1)) == "changed priority from High to Urgent")
    #expect(e("parent_id", .null, .string("i1")) == "made this a sub-issue of TNG-1")
    #expect(e("label_ids", .array([.string("bug")]), .array([.string("feat")])) == "added label Feature and removed label Bug")
    #expect(e("label_ids", .array([]), .array([.string("bug")])) == "added label Bug")
    #expect(e("title", .string("A"), .string("B")) == "changed the title from “A” to “B”")
    #expect(e("estimate", .null, .number(3)) == "set the estimate to 3 points")
    #expect(ws.describe(HistoryEntry(kind: "created", at: "x", actorId: "u1", field: nil, from: nil, to: nil)) == nil)
    #expect(e("updated_at", .string("a"), .string("b")) == nil)
}

// Wave 20 fix: the parent's activity names sub-issues an app added or someone moved out, and
// two added in one write keep their own rows; an issue filed through a person's OAuth grant
// reads "created the issue via <app>".
@Test @MainActor func subIssueEntriesAndViaAppRead() throws {
    let ws = try queryFixture()
    func e(_ from: JSON?, _ to: JSON?) -> HistoryEntry {
        HistoryEntry(kind: "changed", at: "2026-11-02T10:00:00.000Z", actorId: "u2", field: "sub_issues", from: from, to: to)
    }
    #expect(ws.describe(e(nil, .string("i1"))) == "added sub-issue TNG-1")
    #expect(ws.describe(e(.string("i1"), nil)) == "removed sub-issue TNG-1")
    #expect(ws.describe(e(nil, .string("gone"))) == "added sub-issue a sub-issue")
    #expect(e(nil, .string("i1")).id != e(nil, .string("i2")).id, "two sub-issues added at once are two rows")
    let app = OutsideAuthor(.object(["name": "CodeRabbit"]))
    #expect(APIAccessRules.createdLine("Admin", createdAs: nil, createdVia: app) == "Admin created the issue via CodeRabbit")
    #expect(APIAccessRules.createdLine("Admin", createdAs: nil, createdVia: nil) == "Admin created the issue")
    #expect(APIAccessRules.createdLine("Helpdesk", createdAs: OutsideAuthor(.object(["name": "Dana"])), createdVia: nil) == "Dana via Helpdesk created the issue")
    // The synced column (JSON text, as the server stores it) reaches the issue.
    let issue = Issue(row: ["id": "i9", "team_id": "t1", "title": "Flaky login test", "state_id": "s-todo", "created_at": "2026-11-02T10:00:00.000Z",
                            "updated_at": "2026-11-02T10:00:00.000Z", "created_via": .string(#"{"client_id":"c1","name":"TestCollab","icon_url":null}"#)])
    #expect(issue?.createdVia?.name == "TestCollab")
    #expect(Issue(row: ["id": "i8", "team_id": "t1", "title": "x", "state_id": "s-todo"])?.createdVia == nil)
}

@Test @MainActor func searchFindsProjectsAndViews() throws {
    let ws = try queryFixture()
    _ = ws.createProject(name: "Sync engine v1", description: "Offline-first replica")
    _ = ws.createProject(name: "Mobile sync", description: "")
    _ = ws.createProject(name: "Billing", description: "Invoices and sync of payments")
    _ = ws.createView(name: "Sync bugs", filters: "{}", display: "{}")
    // Name prefix first, then name contains, then description.
    #expect(ws.searchProjects("sync").map(\.name) == ["Sync engine v1", "Mobile sync", "Billing"])
    #expect(ws.searchProjects("offline").map(\.name) == ["Sync engine v1"])
    #expect(ws.searchViews("sync").map(\.name) == ["Sync bugs"])
    #expect(ws.searchProjects("  ").isEmpty)
}

@Test @MainActor func liveNotificationsRaiseAlertsOnce() throws {
    let ws = try queryFixture()  // me = u1
    var got: [InboxNotification] = []
    ws.onNewNotifications = { got += $0 }
    func n(_ id: String, user: String, kind: String, read: Bool = false, data: Row = [:]) -> Op {
        var row: Row = ["id": .string(id), "user_id": .string(user), "actor_id": "u2", "kind": .string(kind), "issue_id": "i1",
                        "data": .object(data), "created_at": "2026-11-03T10:00:00.000Z"]
        if read { row["read_at"] = "2026-11-03T10:01:00.000Z" }
        return Op(seq: 1000, entity: "notifications", id: id, kind: "upsert", data: row)
    }
    ws.apply(ops: [n("n1", user: "u1", kind: "status", data: ["to_state_id": "s-done"])])
    #expect(got.map(\.id) == ["n1"])
    #expect(ws.alertText(got[0]).title == "TNG-1 Sync engine: résumé on reconnect")
    #expect(ws.alertText(got[0]).body == "Ola Berg changed the status to Done")
    // The same item again (e.g. marked read later), someone else's, or one already read: no alert.
    var op = n("n1", user: "u1", kind: "status"); op.seq = 1001
    var other = n("n2", user: "u2", kind: "mention"); other.seq = 1002
    var read = n("n3", user: "u1", kind: "assigned", read: true); read.seq = 1003
    ws.apply(ops: [op, other, read])
    #expect(got.count == 1)
    var assigned = n("n4", user: "u1", kind: "assigned"); assigned.seq = 1004
    ws.apply(ops: [assigned])
    #expect(got.last.map { ws.alertText($0).body } == "Ola Berg assigned the issue to you")
}

@Test func alertBodiesArePlainText() {
    #expect(Workspace.plainText("[@Maya Chen](tangent://user/u1) **please** look at <u>this</u>\n![shot.png](/api/files/f1)")
            == "@Maya Chen please look at this shot.png")
}
