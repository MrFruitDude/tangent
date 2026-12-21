import Foundation
import Testing
@testable import TangentKit

// Filter model v2 editing helpers and the display options that reshape sections. The
// matching rules themselves are covered by the shared fixture (ViewFilterFixtureTests).

@MainActor
private func fixtureWorkspace() throws -> Workspace {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("server/tests/fixtures/viewfilter.json")
    let fx = try #require(FastJSON.parse(try Data(contentsOf: url))?.object)
    let ws = Workspace(store: try LocalStore.inMemory())
    let entities = try #require(fx["entities"]?.object)
    ws.replaceAll(entities: entities.mapValues { ($0.array ?? []).compactMap(\.object) }, seq: 1)
    ws.meId = "u1"
    return ws
}

private let fixtureNow = Dates.parse("2026-12-08T03:30:00Z")!
private let utc = TimeZone(identifier: "UTC")!

@MainActor
private func ids(_ s: [IssueSection]) -> [String] { s.flatMap { $0.issues.map(\.id) } }

@MainActor
@Test func operatorsSwitchAndReadPlainly() {
    var f = ViewFilter(conditions: [FilterCondition(.label, .in, ["bug", "ui"]), FilterCondition(.priority, .in, ["1"])])
    f.setOp(0, .includesAll)
    #expect(f.conditions[0] == FilterCondition(.label, .includesAll, ["bug", "ui"]), "values survive an operator switch")
    #expect(f.values(.label) == ["bug", "ui"], "includesAll is a value-list operator the menu edits")
    f.setOp(1, .empty)
    #expect(f.conditions[1].values.isEmpty, "empty/notEmpty carry no values")
    #expect(ViewFilter.ops(for: .label) == [.in, .includesAll, .notIn, .empty, .notEmpty])
    #expect(ViewFilter.ops(for: .priority) == [.in, .notIn, .empty, .notEmpty])
    #expect(ViewFilter.ops(for: .completedAt) == [.before, .after, .on, .empty, .notEmpty])
    #expect(ViewFilter.opTitle(.includesAll, field: .label) == "includes all of")
    #expect(ViewFilter.opTitle(.notIn, field: .label) == "includes none of")
    #expect(ViewFilter.opTitle(.in, field: .assignee, count: 2) == "is any of")
    #expect(ViewFilter.opTitle(.notIn, field: .assignee) == "is not")
}

@MainActor
@Test func replaceSwapsTheSelectionInsteadOfAdding() {
    var f = ViewFilter()
    f.toggle(.assignee, "u1")
    f.toggle(.assignee, "u2")
    #expect(f.values(.assignee) == ["u1", "u2"])
    f.replace(.assignee, nil)
    #expect(f.values(.assignee) == [nil], "modifier-click leaves only the clicked value")
    f.setOp(0, .notIn)
    f.replace(.assignee, "u2")
    #expect(f.conditions == [FilterCondition(.assignee, .notIn, ["u2"])], "and keeps the operator")
    var g = ViewFilter()
    g.replace(.label, "bug")
    #expect(g.conditions == [FilterCondition(.label, .in, ["bug"])])
}

@MainActor
@Test func nestedGroupsEditAndFilterTheList() throws {
    let ws = try fixtureWorkspace()
    // Core team AND (priority urgent/high OR (labels include all of bug+ui)).
    var f = ViewFilter(conditions: [FilterCondition(.team, .in, ["t1"])])
    f.groups.append(ViewFilter(match: .any))
    f.update(at: [0]) { $0.conditions.append(FilterCondition(.priority, .in, ["1"])) }
    f.update(at: [0]) { $0.groups.append(ViewFilter(conditions: [FilterCondition(.label, .includesAll, ["bug", "ui"])])) }
    #expect(f.group(at: [0, 0])?.conditions.first?.op == .includesAll)
    #expect(f.group(at: [3]) == nil)
    let s = ws.sections(IssueFilter(), view: f, display: DisplayOptions(grouping: .none), now: fixtureNow, timeZone: utc)
    #expect(Set(ids(s)) == ["i1", "i2"])
    // v2 JSON round trip; a v1 filter has no groups/timeZone keys.
    #expect(ViewJSON.decode(ViewFilter.self, ViewJSON.encode(f)) == f)
    #expect(ViewJSON.encode(ViewFilter(conditions: [FilterCondition(.priority, .in, ["1"])])) == #"{"conditions":[{"field":"priority","op":"in","values":["1"]}],"match":"all"}"#)
}

@MainActor
@Test func pageScopeStaysRequiredWhenTheViewMatchesAny() throws {
    let ws = try fixtureWorkspace()
    let any = ViewFilter(match: .any, conditions: [FilterCondition(.priority, .in, ["3"]), FilterCondition(.label, .in, ["bug"])])
    let scoped = any.requiring([FilterCondition(.team, .in, ["t2"])])
    let s = ws.sections(IssueFilter(), view: scoped, display: DisplayOptions(grouping: .none), now: fixtureNow, timeZone: utc)
    #expect(ids(s) == ["m1"], "the page's team condition is not just another 'any' branch")
    #expect(scoped.groups.count == 1 && scoped.match == .all)
    let all = ViewFilter(conditions: [FilterCondition(.priority, .in, ["3"])]).requiring([FilterCondition(.team, .in, ["t2"])])
    #expect(all.groups.isEmpty && all.conditions.count == 2, "an all-filter just gains the condition")
}

@MainActor
@Test func myTeamsFollowsMembership() throws {
    let ws = try fixtureWorkspace()
    let f = ViewFilter(conditions: [FilterCondition(.team, .in, [FilterValue.myTeams])])
    let mine = Set(ids(ws.sections(IssueFilter(), view: f, display: DisplayOptions(grouping: .none), now: fixtureNow, timeZone: utc)))
    #expect(mine == ["i1", "i2", "i3", "i4", "i5", "m1"])
    ws.meId = "u2"  // a different viewer of the same saved filter
    let theirs = Set(ids(ws.sections(IssueFilter(), view: f, display: DisplayOptions(grouping: .none), now: fixtureNow, timeZone: utc)))
    #expect(theirs == ["o1"])
}

@MainActor
@Test func savedViewsCarryTheCreatorsZone() throws {
    let ws = try fixtureWorkspace()
    let filters = ViewJSON.encode(ViewFilter(conditions: [FilterCondition(.startedAt, .on, [FilterValue.today])]))
    let id = ws.createView(name: "Started today", filters: filters, display: "{}", timeZone: TimeZone(identifier: "Europe/Zurich")!)
    #expect(ws.views[id]?.filters.object?["timeZone"]?.string == "Europe/Zurich")
    // Editing keeps the creator's zone even though the edited filter (from another device) lacks it.
    ws.updateView(id, filters: ViewJSON.encode(ViewFilter(match: .any, conditions: [FilterCondition(.startedAt, .on, [FilterValue.today])])))
    #expect(ws.views[id]?.filters.object?["match"]?.string == "any", "the edit applied locally")
    #expect(ws.views[id]?.filters.object?["timeZone"]?.string == "Europe/Zurich")
    // The stored zone decides what "today" means: 20:00Z on Dec 7 is already Dec 7 in Zurich, not Dec 8.
    let saved = try #require(ViewJSON.decode(ViewFilter.self, ws.views[id]!.filtersJSON))
    let la = TimeZone(identifier: "America/Los_Angeles")!
    let s = ws.sections(IssueFilter(), view: saved, display: DisplayOptions(grouping: .none), now: fixtureNow, timeZone: la)
    #expect(ids(s).isEmpty, "in Zurich it is already Dec 8, so i1 (started Dec 7, 21:00 local) is not 'today'")
}

@MainActor
@Test func reverseFlipsOrderingButNotManual() throws {
    let ws = try fixtureWorkspace()
    var d = DisplayOptions(grouping: .none, ordering: .created)
    let base = IssueFilter(teamId: "t1")
    let forward = ids(ws.sections(base, display: d, now: fixtureNow))
    d.reverse = true
    #expect(ids(ws.sections(base, display: d, now: fixtureNow)) == forward.reversed())
    d.ordering = .manual
    let manualReversed = ids(ws.sections(base, display: d, now: fixtureNow))
    d.reverse = false
    #expect(ids(ws.sections(base, display: d, now: fixtureNow)) == manualReversed, "manual order has no direction")
}

@MainActor
@Test func subIssuesNestUnderTheirParentInListLayout() throws {
    let ws = try fixtureWorkspace()
    var d = DisplayOptions(grouping: .none, ordering: .priority)
    let base = IssueFilter(teamId: "t1")
    // Priority order: i2 (high), i1 (medium), i5 (low), i4 (low), i3 (none); i4 is i2's child.
    let flat = ids(ws.sections(base, display: d, now: fixtureNow))
    #expect(flat.firstIndex(of: "i4")! > flat.firstIndex(of: "i1")!)
    d.nestSubIssues = true
    let nested = ws.sections(base, display: d, now: fixtureNow)
    let order = ids(nested)
    #expect(order.firstIndex(of: "i4") == order.firstIndex(of: "i2")! + 1, "the child follows its parent")
    #expect(nested[0].depth == ["i4": 1])
    // Not in board layout, and not when sub-issues are hidden.
    d.layout = .board
    #expect(ws.sections(base, display: d, now: fixtureNow).allSatisfy { $0.depth.isEmpty })
    d.layout = .list; d.showSubIssues = false
    #expect(!ids(ws.sections(base, display: d, now: fixtureNow)).contains("i4"))
    // A child whose parent sits in another group stays a plain row there.
    d.showSubIssues = true; d.grouping = .status
    let byStatus = ws.sections(base, display: d, now: fixtureNow)
    #expect(byStatus.allSatisfy { $0.depth.isEmpty || $0.issues.contains { $0.id == "i2" } })
}

@MainActor
@Test func groupsFollowACustomSequenceAndReset() throws {
    let ws = try fixtureWorkspace()
    var d = DisplayOptions(grouping: .priority)
    let base = IssueFilter(teamId: "t1")
    let standard = ws.sections(base, display: d, now: fixtureNow).map(\.id)
    #expect(standard == ["priority:1", "priority:2", "priority:3", "priority:4", "priority:0"])
    d.moveGroup("priority:0", to: 0, current: standard)
    d.moveGroup("priority:1", to: 4, current: ws.sections(base, display: d, now: fixtureNow).map(\.id))
    #expect(ws.sections(base, display: d, now: fixtureNow).map(\.id) == ["priority:0", "priority:2", "priority:3", "priority:4", "priority:1"])
    // Groups the sequence doesn't name (not present when it was set) keep their default order, last.
    var partial = DisplayOptions(grouping: .priority)
    partial.groupOrder = ["priority:4"]
    #expect(ws.sections(base, display: partial, now: fixtureNow).map(\.id) == ["priority:4", "priority:1", "priority:2", "priority:3", "priority:0"])
    d.resetGroupOrder()
    #expect(ws.sections(base, display: d, now: fixtureNow).map(\.id) == standard)
}

@MainActor
@Test func displayOptionsJSONStaysBackwardCompatible() {
    let v1 = DisplayOptions()
    let json = ViewJSON.encode(v1)
    #expect(!json.contains("reverse") && !json.contains("nestSubIssues") && !json.contains("groupOrder"))
    var v2 = DisplayOptions(grouping: .label, ordering: .priority)
    v2.reverse = true; v2.nestSubIssues = true; v2.groupOrder = ["label:bug"]
    v2.fields = [.identifier, .project, .cycle, .milestone, .links, .pullRequests, .dueDate, .estimate]
    #expect(ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(v2)) == v2)
    // An older stored value decodes with the new options off.
    let old = ViewJSON.decode(DisplayOptions.self, #"{"layout":"list","grouping":"status","fields":["priority","future-field"]}"#)
    #expect(old?.reverse == false && old?.nestSubIssues == false && old?.groupOrder == [] && old?.fields == [.priority])
}

@MainActor
@Test func importedStatusIDsUseTheNamedMenuOption() throws {
    let ws = try fixtureWorkspace()
    let filter = ViewFilter(conditions: [FilterCondition(.status, .in, ["s-todo"])])
    let values = filter.values(.status)
    #expect(values.map { ws.filterOptionValue(.status, $0) } == ["Todo"])
    #expect(ws.filterOptionValue(.status, "Todo") == "Todo")
    #expect(ws.filterOptionValue(.project, "s-todo") == "s-todo")
    #expect(ws.filterOptionValue(.assignee, nil) == nil)
    #expect(values == ["s-todo"])
}

@Test func editingAnEstimateKeepsOnlyOneNumericBound() {
    var filter = ViewFilter(conditions: [FilterCondition(.estimate, .in, [nil, "3", "5"])])
    #expect(ViewFilter.ops(for: .estimate) == [.in, .notIn, .gte, .lte, .gt, .lt, .empty, .notEmpty])
    filter.setOp(0, .gte)
    #expect(filter.conditions == [FilterCondition(.estimate, .gte, ["3"])])
    #expect(ViewFilter.opTitle(.gte, field: .estimate) == "at least")
    filter.setOp(0, .lte)
    #expect(filter.conditions == [FilterCondition(.estimate, .lte, ["3"])])
    #expect(ViewFilter.opTitle(.lte, field: .estimate) == "at most")
    filter.setOp(0, .empty)
    #expect(filter.conditions[0].values.isEmpty)
    filter.setOp(0, .lt)
    #expect(filter.conditions[0].values == ["0"])
}

@MainActor
@Test func crossTeamFilterSummaryPreservesGroupsAndStoredStatusIDs() throws {
    let ws = try fixtureWorkspace()
    let status = FilterCondition(.status, .in, ["s-todo", "m-todo"])
    let any = ViewFilter(match: .any, conditions: [
        FilterCondition(.label, .in, ["Feature"]), FilterCondition(.project, .in, ["Error states"])
    ])
    let filter = ViewFilter(conditions: [status], groups: [any, ViewFilter()])
    #expect(ws.filterDisplayValues(status) == ["Todo"])
    let summary = filter.directorySummary { ws.filterDisplayValues($0).compactMap { $0 }.joined(separator: ", ") }
    #expect(summary == "Todo and (Feature or Error states)")
    #expect(filter.values(.status) == ["s-todo", "m-todo"])
}
