import Foundation
import Testing
@testable import TangentKit

/// TNG and MOB, three people, issues with assignees, labels and projects, and views in every
/// scope: a workspace view, TNG views (one pinned as a tab), a project tab and one personal.
@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let empty: JSON = ["match": "all", "conditions": []]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Ola Berg"], ["id": "u3", "name": "Jonas Weber"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 4], ["id": "t2", "key": "MOB", "name": "Mobile", "issue_seq": 1]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D"], ["id": "perf", "name": "Performance", "color": "#5E6AD2"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "m-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 2],
        ],
        "projects": [["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "sort_order": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash", "state_id": "s-todo", "priority": 1, "assignee_id": "u2", "label_ids": ["bug", "perf"], "project_id": "p1", "sort_order": 1],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Slow", "state_id": "s-todo", "priority": 2, "assignee_id": "u2", "label_ids": ["perf"], "sort_order": 2],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Typo", "state_id": "s-done", "priority": 4, "label_ids": [], "project_id": "p1", "sort_order": 3],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Mine", "state_id": "s-todo", "priority": 3, "assignee_id": "u1", "label_ids": ["bug"], "sort_order": 4],
            ["id": "m1", "team_id": "t2", "number": 1, "title": "Widget", "state_id": "m-todo", "priority": 0, "label_ids": [], "sort_order": 1],
        ],
        "views": [
            ["id": "ws", "name": "Everything", "shared": true, "owner_id": "u2", "filters": empty, "display": ["grouping": "assignee"]],
            ["id": "bugs", "name": "Bugs", "team_id": "t1", "shared": true, "owner_id": "u1", "filters": ["match": "all", "conditions": [["field": "label", "op": "in", "values": ["bug"]]], "timeZone": "Europe/Zurich"], "display": ["layout": "board"], "kind": "issues"],
            ["id": "tab", "name": "Urgent", "team_id": "t1", "shared": true, "owner_id": "u2", "filters": empty, "display": [:], "kind": "issues", "pinned": true, "sort_order": 1],
            ["id": "ptab", "name": "Sync bugs", "project_id": "p1", "shared": true, "owner_id": "u2", "filters": empty, "display": [:], "kind": "issues", "sort_order": 1],
            ["id": "mine", "name": "Scratch", "team_id": "t1", "shared": false, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues"],
            ["id": "plist", "name": "Projects", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "projects", "pinned": true],
        ],
        "view_preferences": [
            ["id": "pref-other", "user_id": "u2", "view_key": "team/t1", "display": ["grouping": "priority"]],
        ],
    ], seq: 1)
    return ws
}

// MARK: VIEW-05 directory and picker, VIEW-09 scopes

@MainActor
@Test func directoryListsIssueViewsInEveryScopeSharedFirstAndPickerMatchesNameOrScope() throws {
    let ws = try fixture()
    // Workspace page: every view (workspace, team, project tab, project list), shared before personal.
    #expect(ws.viewDirectory(team: nil).map(\.name) == ["Bugs", "Everything", "Projects", "Sync bugs", "Urgent", "Scratch"])
    // A team page: that team's own views, tabs included, not its projects' tabs.
    #expect(ws.viewDirectory(team: "t1").map(\.name) == ["Bugs", "Urgent", "Scratch"])
    #expect(ws.views["ws"]!.scope == .workspace && ws.views["bugs"]!.scope == .team("t1") && ws.views["ptab"]!.scope == .project("p1"))
    #expect(["ws", "bugs", "ptab"].map { ws.scopeName(ws.views[$0]!) } == ["Workspace", "Core", "Sync engine"])
    // Picker: a prefix match first, then other matches; the scope name matches too.
    #expect(ws.viewPicker("u").map(\.name) == ["Urgent", "Bugs", "Sync bugs"])
    #expect(ws.viewPicker("sync").map(\.name) == ["Sync bugs"])
    #expect(ws.viewPicker("core").map(\.name).sorted() == ["Bugs", "Scratch", "Urgent"])
}

// MARK: VIEW-07 duplicate, VIEW-17 owner, VIEW-09 move, VIEW-10 team tabs

@MainActor
@Test func duplicateCopiesFiltersDisplayAndScopeAsMyPersonalView() throws {
    let ws = try fixture()
    let id = try #require(ws.duplicateView("bugs"))
    let copy = try #require(ws.views[id])
    #expect(copy.name == "Bugs copy" && copy.teamId == "t1" && copy.ownerId == "u1" && !copy.shared)
    #expect(copy.filters == ws.views["bugs"]!.filters, "same conditions, same time zone")
    #expect(copy.display == ws.views["bugs"]!.display)
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.kind == "create" && sent.data["kind"] == .string("issues") && sent.data["shared"] == .bool(false))
    // A project tab's copy is another tab of that project.
    let tabCopy = try #require(ws.duplicateView("ptab", name: "Sync bugs 2"))
    #expect(ws.views[tabCopy]?.projectId == "p1")
}

@MainActor
@Test func ownersScopesAndTeamTabsSendTheRightChanges() throws {
    let ws = try fixture()
    ws.setViewOwner("bugs", "u3")
    #expect(ws.store.outbox().last?.data == ["owner_id": .string("u3")])
    #expect(ws.views["bugs"]?.ownerId == "u3")
    let before = ws.store.outboxCount()
    ws.setViewOwner("mine", "u2")
    #expect(ws.store.outboxCount() == before, "a personal view stays with its owner")

    #expect(ws.teamTabs("t1").map(\.name) == ["Urgent"])
    ws.setTeamTab("mine", true)
    #expect(ws.store.outbox().last?.data == ["pinned": .bool(true), "sort_order": .number(2), "shared": .bool(true)])
    #expect(ws.teamTabs("t1").map(\.name) == ["Urgent", "Scratch"])
    ws.setTeamTab("tab", false)
    #expect(ws.teamTabs("t1").map(\.name) == ["Scratch"])
    #expect(!ws.views["ws"]!.isTeamTab && !ws.views["plist"]!.isTeamTab)

    ws.moveView("bugs", toTeam: "t2")
    #expect(ws.views["bugs"]?.teamId == "t2")
    ws.moveView("mine", toTeam: nil)
    #expect(ws.store.outbox().last?.data == ["team_id": .null, "pinned": .bool(false)])
}

// MARK: VIEW-16 following

@MainActor
@Test func followingAViewCreatesAndDeletesMySubscription() throws {
    let ws = try fixture()
    #expect(!ws.isFollowingView("bugs"))
    ws.followView("bugs", true)
    #expect(ws.isFollowingView("bugs"))
    let create = try #require(ws.store.outbox().last)
    #expect(create.entity == "view_subscriptions" && create.kind == "create" && create.data == ["view_id": .string("bugs")])
    ws.followView("bugs", true)
    #expect(ws.store.outbox().count == 1, "following twice sends nothing")
    ws.followView("bugs", false)
    #expect(!ws.isFollowingView("bugs") && ws.store.outbox().last?.kind == "delete")
    #expect(NotificationKind(rawValue: "view_entered") == .viewEntered && NotificationKind(rawValue: "view_closed") == .viewClosed)
}

// MARK: VIEW-42 / VIEW-43 display preferences

@MainActor
@Test func displayPrecedenceIsMineThenTheWorkspaceDefaultThenBuiltIn() throws {
    let ws = try fixture()
    let builtIn = DisplayOptions(grouping: .status)
    // Someone else's own options never apply to me.
    #expect(ws.personalDisplay("team/t1") == nil)
    #expect(ws.display(for: "team/t1", builtIn: builtIn) == builtIn)
    // A saved view's own display is its default.
    #expect(ws.display(for: "view/bugs", builtIn: builtIn).layout == .board)
    #expect(ws.display(for: "view/ws", builtIn: builtIn).grouping == .assignee)

    // My tweak wins and is sent as my private row.
    var mine = DisplayOptions(grouping: .priority)
    mine.layout = .board
    ws.setPersonalDisplay("team/t1", mine)
    #expect(ws.display(for: "team/t1", builtIn: builtIn) == mine)
    let created = try #require(ws.store.outbox().last)
    #expect(created.entity == "view_preferences" && created.kind == "create" && created.data["view_key"] == .string("team/t1") && created.data["user_id"] == .string("u1"))
    mine.grouping = .assignee
    ws.setPersonalDisplay("team/t1", mine)
    #expect(ws.store.outbox().last?.kind == "update")
    ws.setPersonalDisplay("team/t1", mine)
    #expect(ws.store.outbox().count == 2, "an unchanged value sends nothing")

    // Save as the workspace default: a row without an owner, and my copy goes away.
    ws.saveDisplayAsDefault("team/t1", mine)
    let sent = ws.store.outbox().suffix(2)
    #expect(sent.first?.data["user_id"] == .null && sent.first?.data["view_key"] == .string("team/t1"))
    #expect(sent.last?.kind == "delete")
    #expect(ws.personalDisplay("team/t1") == nil)
    #expect(ws.workspaceDisplay("team/t1") == mine)
    #expect(ws.display(for: "team/t1", builtIn: builtIn) == mine)

    // A tweak on a saved view, then reset: back to the view's own display.
    ws.setPersonalDisplay("view/bugs", DisplayOptions(grouping: .label))
    #expect(ws.display(for: "view/bugs", builtIn: builtIn).grouping == .label)
    ws.setPersonalDisplay("view/bugs", nil)
    #expect(ws.display(for: "view/bugs", builtIn: builtIn).layout == .board)
    // Saving a saved view's display as default writes the view itself.
    ws.saveDisplayAsDefault("project/p1/view/ptab", DisplayOptions(grouping: .priority))
    #expect(ws.views["ptab"].flatMap { ViewJSON.decode(DisplayOptions.self, $0.displayJSON) }?.grouping == .priority)
}

// MARK: VIEW-15 summary sidebar

@MainActor
@Test func summaryBreaksIssuesDownByAssigneeLabelAndProjectAndARowNarrowsTheFilter() throws {
    let ws = try fixture()
    let list = ["i1", "i2", "i3", "i4"].compactMap { ws.issues[$0] }
    #expect(ws.summary(list, by: .assignee).map { "\($0.title) \($0.count)" } == ["Ola Berg 2", "Maya Chen 1", "No assignee 1"])
    #expect(ws.summary(list, by: .label).map { "\($0.title) \($0.count)" } == ["Bug 2", "Performance 2", "No label 1"])
    #expect(ws.summary(list, by: .project).map { "\($0.title) \($0.count)" } == ["Sync engine 2", "No project 2"])
    // Clicking a row replaces any condition on that field with exactly that value.
    var f = ViewFilter(conditions: [FilterCondition(.assignee, .in, ["u1", "u3"]), FilterCondition(.priority, .in, ["1"])])
    f = f.narrowed(.assignee, to: "u2")
    #expect(f.conditions == [FilterCondition(.priority, .in, ["1"]), FilterCondition(.assignee, .in, ["u2"])])
    #expect(ViewFilter().narrowed(.project, to: nil).conditions == [FilterCondition(.project, .empty)])
}

// MARK: VIEW-11 / 12 / 13 links

@MainActor
@Test func linksRoundTripFiltersAndOneOffIssueLists() throws {
    let ws = try fixture()
    let filter = ViewFilter(match: .any, conditions: [FilterCondition(.priority, .in, ["1", nil]), FilterCondition(.title, .contains, ["a&b=c #1"])],
                            groups: [ViewFilter(conditions: [FilterCondition(.dueDate, .before, ["-P1W"])])], timeZone: "Europe/Zurich")
    for base in [nil, URL(string: "https://tangent.example/")] as [URL?] {
        let link = ViewLink.list("team/TNG/active", filter: filter, base: base)
        let url = try #require(URL(string: link))
        #expect(ViewLink.filter(in: url) == filter)
        #expect(ViewLink.path(of: url) == ["team", "TNG", "active"])
    }
    #expect(ViewLink.list("my-issues/assigned", filter: ViewFilter()) == "tangent://my-issues/assigned")
    #expect(ViewLink.view("v-1") == "tangent://view/v-1")
    #expect(ViewLink.view("v-1", base: URL(string: "http://127.0.0.1:7831")) == "http://127.0.0.1:7831/view/v-1")

    let adHoc = try #require(URL(string: ViewLink.issues(["TNG-1", "TNG-4", "MOB-1"])))
    #expect(adHoc.absoluteString == "tangent://issues?ids=TNG-1,TNG-4,MOB-1")
    let keys = ViewLink.issueKeys(in: adHoc)
    #expect(keys == ["TNG-1", "TNG-4", "MOB-1"])
    let ids = ws.issueIds(forKeys: keys + ["TNG-99", "tng-1"])
    #expect(ids == ["i1", "i4", "m1"], "unknown keys are skipped, repeats kept once")
    // The one-off list shows exactly those issues, whatever their team or status.
    var base = IssueFilter()
    base.onlyIssueIds = ids
    base.includesTriage = true
    let shown = ws.sections(base, display: DisplayOptions(grouping: .none)).flatMap(\.issues).map(\.id).sorted()
    #expect(shown == ["i1", "i4", "m1"])
}

@MainActor
@Test func teamProjectScopeFollowsTheViewAcrossPinAndMove() throws {
    let ws = try fixture()
    let id = ws.createView(name: "Mobile planning", teamId: "t2", filters: "{}", display: "{}",
                           shared: true, extra: ["kind": "projects"])
    #expect(ws.viewDirectory(team: "t2").contains { $0.id == id })
    #expect(!ws.viewDirectory(team: "t1").contains { $0.id == id })
    #expect(ws.projects(ws.sortedProjects, matching: id).isEmpty)
    ws.setPinned(id, true)
    #expect(ws.projects(ws.sortedProjects, matching: id).isEmpty)
    #expect(!ws.teamTabs("t2").contains { $0.id == id })
    ws.moveView(id, toTeam: "t1")
    #expect(ws.projects(ws.sortedProjects, matching: id).map(\.id) == ["p1"])
    ws.moveView(id, toTeam: nil)
    #expect(!ws.viewDirectory(team: "t1").contains { $0.id == id })
    #expect(ws.projects(ws.sortedProjects, matching: id).map(\.id) == ["p1"])
}
