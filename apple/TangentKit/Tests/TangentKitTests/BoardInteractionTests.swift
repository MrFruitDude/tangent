import Foundation
import Testing
@testable import TangentKit

// List and board interaction: sub-grouping (swimlanes), keyboard reordering, the shared
// priority rank, status changes that land on top, hidden columns and find in view.

@MainActor
private func boardFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D"], ["id": "u2", "name": "Ola Berg", "color": "#30A46C"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 6]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 3],
        ],
        "issues": [
            ["id": "a", "team_id": "t1", "number": 1, "title": "Alpha sync", "state_id": "s-todo", "priority": 2, "sort_order": 50, "priority_sort_order": 5, "assignee_id": "u1"],
            ["id": "b", "team_id": "t1", "number": 2, "title": "Board lanes", "state_id": "s-todo", "priority": 2, "sort_order": 40, "priority_sort_order": 9, "assignee_id": "u2"],
            ["id": "c", "team_id": "t1", "number": 3, "title": "Card focus ring", "state_id": "s-todo", "priority": 0, "sort_order": 30, "priority_sort_order": 99, "assignee_id": "u1"],
            ["id": "d", "team_id": "t1", "number": 4, "title": "Drag to reorder", "state_id": "s-todo", "priority": 1, "sort_order": 20, "priority_sort_order": 1],
            ["id": "e", "team_id": "t1", "number": 5, "title": "Edge cases", "state_id": "s-prog", "priority": 3, "sort_order": 10, "assignee_id": "u2"],
        ],
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

private func ids(_ s: IssueSection?) -> [String] { s?.issues.map(\.id) ?? [] }

@MainActor
@Test func subGroupingBuildsLanesInsideEachSection() throws {
    let ws = try boardFixture()
    var d = DisplayOptions(layout: .board, grouping: .status, ordering: .manual)
    d.subGrouping = .assignee
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: d)
    #expect(sections.map(\.title) == ["In Progress", "Todo"])
    let todo = sections[1]
    // Every section carries the same lanes, in one canonical order, so rows line up on the board.
    #expect(todo.lanes.map(\.title) == ["Maya Chen", "Ola Berg", "No assignee"])
    #expect(sections[0].lanes.map(\.id) == todo.lanes.map(\.id))
    #expect(todo.lanes.map { $0.issues.map(\.id) } == [["a", "c"], ["b"], ["d"]], "lanes keep the section's order")
    #expect(sections[0].lanes.map { $0.issues.map(\.id) } == [[], ["e"], []])
    // Board rows: one per lane, a cell per column.
    let lanes = ws.swimlanes(sections)
    #expect(lanes.map(\.title) == ["Maya Chen", "Ola Berg", "No assignee"])
    #expect(lanes[1].cells["state:started/In Progress"]?.map(\.id) == ["e"])
    #expect(lanes.map(\.count) == [2, 2, 1])
    // Same dimension twice, or none: no lanes.
    d.subGrouping = .status
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: d).allSatisfy { $0.lanes.isEmpty })
    d.subGrouping = .none
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: d).allSatisfy { $0.lanes.isEmpty })
}

@MainActor
@Test func droppingIntoACellSetsColumnAndLaneValues() throws {
    let ws = try boardFixture()
    var d = DisplayOptions(layout: .board, grouping: .status)
    d.subGrouping = .assignee
    let s = ws.sections(IssueFilter(teamId: "t1"), display: d)
    let prog = s.first { $0.title == "In Progress" }!
    let todo = s.first { $0.title == "Todo" }!
    // Card "d" (Todo, no assignee) dropped into In Progress × Ola Berg, above "e".
    ws.move(["d"], to: prog.value, from: todo.value, ordered: prog.lanes[1].issues, index: 0, lane: .assignee("u2"), laneFrom: .assignee(nil))
    #expect(ws.issues["d"]?.stateId == "s-prog")
    #expect(ws.issues["d"]?.assigneeId == "u2")
    #expect(ws.issues["d"]!.sortOrder > ws.issues["e"]!.sortOrder)
}

@MainActor
@Test func displayOptionsRoundTripSubGroupingAndHiddenColumns() throws {
    var d = DisplayOptions(layout: .board)
    // A view saved before these options encodes exactly as before.
    #expect(!ViewJSON.encode(d).contains("subGrouping"))
    #expect(!ViewJSON.encode(d).contains("hiddenGroups"))
    d.subGrouping = .priority
    d.toggleHidden("state:completed/Done")
    #expect(d.hiddenGroups == ["state:completed/Done"])
    let back = ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(d))
    #expect(back == d)
    d.toggleHidden("state:completed/Done")
    #expect(d.hiddenGroups.isEmpty)
    #expect(ViewJSON.decode(DisplayOptions.self, "{\"layout\":\"board\"}")?.subGrouping == IssueGrouping.none)
}

@MainActor
@Test func hiddenColumnsSitAtTheEndAndStillTakeDrops() throws {
    let ws = try boardFixture()
    var d = DisplayOptions(layout: .board, grouping: .status)
    d.showEmptyGroups = true
    d.toggleHidden("state:unstarted/Todo")
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: d)
    let (shown, hidden) = sections.splitHidden(d)
    #expect(shown.map(\.title) == ["In Progress", "Done"])
    #expect(hidden.map(\.title) == ["Todo"])
    // A drop on the collapsed column moves the card without unhiding it.
    ws.move(["e"], to: hidden[0].value, ordered: hidden[0].issues, index: 0)
    #expect(ws.issues["e"]?.stateId == "s-todo")
    #expect(d.hiddenGroups == ["state:unstarted/Todo"])
}

@MainActor
@Test func keyboardNudgesAndJumpsReorderManually() throws {
    let ws = try boardFixture()
    let d = DisplayOptions(grouping: .none, ordering: .manual)
    func order() -> [String] { ids(ws.sections(IssueFilter(teamId: "t1"), display: d).first) }
    #expect(order() == ["a", "b", "c", "d", "e"])
    func nudge(_ sel: [String], _ r: Reorder) {
        let s = ws.sections(IssueFilter(teamId: "t1"), display: d)[0]
        ws.reorder(sel, in: s.issues, r, value: s.value)
    }
    nudge(["c"], .up)
    #expect(order() == ["a", "c", "b", "d", "e"])
    nudge(["c"], .up)
    #expect(order() == ["c", "a", "b", "d", "e"])
    nudge(["c"], .up)
    #expect(order() == ["c", "a", "b", "d", "e"], "already first: no change")
    nudge(["a", "b"], .down)
    #expect(order() == ["c", "d", "a", "b", "e"], "a selected block moves together")
    nudge(["e"], .top)
    #expect(order() == ["e", "c", "d", "a", "b"])
    nudge(["e", "c"], .bottom)
    #expect(order() == ["d", "a", "b", "e", "c"])
    // No-ops write nothing.
    let before = ws.revision
    nudge(["c"], .bottom)
    #expect(ws.revision == before)
    #expect(Workspace.reorderIndex(["x"], in: [], .up) == nil)
}

@MainActor
@Test func priorityOrderingUsesTheSharedRankAndSinksNoPriority() throws {
    let ws = try boardFixture()
    let d = DisplayOptions(grouping: .none, ordering: .priority)
    func order() -> [String] { ids(ws.sections(IssueFilter(teamId: "t1"), display: d).first) }
    // Urgent d, then the two Highs by priority rank (b 9 before a 5), Medium e, no-priority c last
    // even though its rank is the largest.
    #expect(order() == ["d", "b", "a", "e", "c"])
    // Dragging a above b (both High) changes only the priority rank, not the manual one.
    let manualBefore = ws.issues["a"]!.sortOrder
    var list = ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues
    ws.move(["a"], to: .all, ordered: list, index: 1, rank: .priority)
    #expect(order() == ["d", "a", "b", "e", "c"])
    #expect(ws.issues["a"]?.sortOrder == manualBefore)
    #expect(ws.issues["a"]!.prioritySortOrder > 9)
    // Dropping the no-priority issue among the Highs takes that priority so it stays put.
    list = ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues
    ws.move(["c"], to: .all, ordered: list, index: 2, rank: .priority)
    #expect(ws.issues["c"]?.priority == .high)
    #expect(order() == ["d", "a", "c", "b", "e"])
}

@MainActor
@Test func equalRanksAreRenumberedOnDrop() throws {
    let ws = try boardFixture()
    for id in ["a", "b"] { ws.updateIssues([id], ["priority_sort_order": .number(3)]) }
    let d = DisplayOptions(grouping: .none, ordering: .priority)
    let list = ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues
    let highs = list.filter { $0.priority == .high }.map(\.id)
    // Put c (no priority) between the two tied Highs: the band is renumbered so it fits.
    ws.move(["c"], to: .all, ordered: list, index: list.firstIndex { $0.id == highs[1] }!, rank: .priority)
    let after = ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues.map(\.id)
    #expect(after.firstIndex(of: "c") == after.firstIndex(of: highs[0])! + 1)
    #expect(Set([ws.issues["a"]!.prioritySortOrder, ws.issues["b"]!.prioritySortOrder, ws.issues["c"]!.prioritySortOrder]).count == 3)
}

@MainActor
@Test func keyboardStatusChangeLandsOnTopOfTheNewColumn() throws {
    let ws = try boardFixture()
    let d = DisplayOptions(layout: .board, grouping: .status)
    ws.setStateAtTop(["c"], "s-prog")
    let prog = ws.sections(IssueFilter(teamId: "t1"), display: d).first { $0.title == "In Progress" }
    #expect(ids(prog) == ["c", "e"])
    // Several at once keep their relative order; an unchanged status does not move.
    let topBefore = ws.issues["c"]!.sortOrder
    ws.setStateAtTop(["b", "d", "c"], "s-prog")
    #expect(ws.issues["c"]!.sortOrder == topBefore)
    let after = ws.sections(IssueFilter(teamId: "t1"), display: d).first { $0.title == "In Progress" }
    #expect(ids(after) == ["b", "d", "c", "e"])
}

@MainActor
@Test func findInViewMatchesTitleWordsOrExactIdentifier() throws {
    let ws = try boardFixture()
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: DisplayOptions(grouping: .status))
    func found(_ q: String) -> [String] { ws.find(sections, q).flatMap { $0.issues.map(\.id) } }
    #expect(found("") == ["e", "a", "b", "c", "d"])
    #expect(found("board") == ["b"])
    #expect(found("CARD ring") == ["c"], "every word, any case, any order")
    #expect(found("tng-5") == ["e"])
    #expect(found("tng-") == [], "an identifier must be exact")
    #expect(ws.find(sections, "edge").map(\.title) == ["In Progress"], "sections left empty drop out")
    #expect(ws.find(sections, "edge", keepEmpty: true).map(\.title) == ["In Progress", "Todo"])
}

// Wave 5 fix (PROP-06): a priority-ordered drop changes priority only strictly between two
// cards that share another priority, or when moving to another priority group.
@MainActor
@Test func priorityDropKeepsPriorityAtEndsBoundariesAndStatusMoves() throws {
    let ws = try boardFixture()
    let d = DisplayOptions(grouping: .none, ordering: .priority)
    func list() -> [TangentKit.Issue] { ws.sections(IssueFilter(teamId: "t1"), display: d)[0].issues }
    // Order: d Urgent, b High, a High, e Medium, c none.
    // Dropped past the last card (no card below): keeps Urgent.
    ws.move(["d"], to: .all, ordered: list(), index: 4, rank: .priority)
    #expect(ws.issues["d"]?.priority == .urgent)
    // Dropped above the first card (no card above): keeps no priority.
    ws.move(["c"], to: .all, ordered: list(), index: 0, rank: .priority)
    #expect(ws.issues["c"]?.priority == Priority.none)
    // Dropped on the boundary between Urgent d and High b: keeps Medium.
    ws.move(["e"], to: .all, ordered: list(), index: 1, rank: .priority)
    #expect(ws.issues["e"]?.priority == .medium)
    #expect(list().map(\.id) == ["d", "b", "a", "e", "c"])

    // A status move on a priority-ordered board, dropped below e (no card below): status
    // changes, priority stays High.
    let board = DisplayOptions(layout: .board, grouping: .status, ordering: .priority)
    let cols = ws.sections(IssueFilter(teamId: "t1"), display: board)
    let todo = cols.first { $0.title == "Todo" }!, prog = cols.first { $0.title == "In Progress" }!
    ws.move(["a"], to: prog.value, from: todo.value, ordered: prog.issues, index: prog.issues.count, rank: .priority)
    #expect(ws.issues["a"]?.stateId == "s-prog")
    #expect(ws.issues["a"]?.priority == .high)
    // Into an empty column: status changes, priority stays.
    var showEmpty = board
    showEmpty.showEmptyGroups = true
    let done = ws.sections(IssueFilter(teamId: "t1"), display: showEmpty).first { $0.title == "Done" }!
    ws.move(["b"], to: done.value, ordered: done.issues, index: 0, rank: .priority)
    #expect(ws.issues["b"]?.stateId == "s-done")
    #expect(ws.issues["b"]?.priority == .high)

    // Priority grouping: dropping e at the end of the High group makes it High, ranked last there.
    let byPriority = DisplayOptions(grouping: .priority, ordering: .priority)
    let ws2 = try boardFixture()
    let groups = ws2.sections(IssueFilter(teamId: "t1"), display: byPriority)
    let high = groups.first { $0.value == .priority(.high) }!
    let medium = groups.first { $0.value == .priority(.medium) }!
    ws2.move(["e"], to: high.value, from: medium.value, ordered: high.issues, index: high.issues.count, rank: .priority)
    #expect(ws2.issues["e"]?.priority == .high)
    let after = ws2.sections(IssueFilter(teamId: "t1"), display: byPriority).first { $0.value == .priority(.high) }!
    #expect(after.issues.map(\.id) == ["b", "a", "e"])
}
