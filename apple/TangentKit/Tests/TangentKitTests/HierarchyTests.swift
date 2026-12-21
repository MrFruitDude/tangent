import Foundation
import Testing
@testable import TangentKit

/// A team with a parent issue, two children and a grandchild, plus blocking relations.
@MainActor
private func hierarchyFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let iso = ISO8601DateFormatter()
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true], ["id": "u2", "name": "Jonas", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 9, "auto_close_parent": true]],
        "cycles": [["id": "cy1", "team_id": "t1", "number": 1,
                    "starts_at": .string(iso.string(from: Date().addingTimeInterval(-86_400))), "ends_at": .string(iso.string(from: Date().addingTimeInterval(13 * 86_400)))],
                   ["id": "cy0", "team_id": "t1", "number": 0, "starts_at": "2026-01-01T00:00:00Z", "ends_at": "2026-01-15T00:00:00Z", "completed_at": "2026-01-15T00:00:00Z"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-doing", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "s-dup", "team_id": "t1", "name": "Duplicate", "type": "canceled", "position": 7, "locked": true],
        ],
        "labels": [["id": "l1", "name": "Bug", "color": "#f00"]],
        "projects": [["id": "p1", "name": "Launch", "status": "started", "team_ids": ["t1"], "sort_order": 1]],
        "issues": [
            ["id": "par", "team_id": "t1", "number": 1, "title": "Parent", "description": "The plan", "state_id": "s-doing", "priority": 2,
             "assignee_id": "u1", "project_id": "p1", "cycle_id": "cy1", "label_ids": ["l1"], "sort_order": 10, "estimate": 3],
            ["id": "c1", "team_id": "t1", "number": 2, "title": "First", "state_id": "s-todo", "parent_id": "par", "label_ids": [], "sort_order": 9,
             "priority": 4, "updated_at": "2026-12-05T00:00:00.000Z"],
            ["id": "c2", "team_id": "t1", "number": 3, "title": "Second", "state_id": "s-done", "parent_id": "par", "label_ids": [], "sort_order": 8,
             "priority": 1, "updated_at": "2026-12-06T00:00:00.000Z"],
            ["id": "c3", "team_id": "t1", "number": 4, "title": "Third", "state_id": "s-doing", "parent_id": "par", "label_ids": [], "sort_order": 7,
             "priority": 1, "updated_at": "2026-12-07T00:00:00.000Z"],
            ["id": "g1", "team_id": "t1", "number": 5, "title": "Grandchild", "state_id": "s-todo", "parent_id": "c1", "label_ids": ["l1"], "sort_order": 6],
            ["id": "x", "team_id": "t1", "number": 6, "title": "Blocker", "state_id": "s-todo", "label_ids": [], "sort_order": 5],
            ["id": "y", "team_id": "t1", "number": 7, "title": "Blocked", "state_id": "s-todo", "label_ids": [], "sort_order": 4],
            ["id": "z", "team_id": "t1", "number": 8, "title": "Done blocker", "state_id": "s-done", "label_ids": [], "sort_order": 3],
            ["id": "d", "team_id": "t1", "number": 9, "title": "Dupe", "state_id": "s-dup", "label_ids": [], "sort_order": 2],
        ],
        "issue_relations": [
            ["id": "r1", "issue_id": "x", "related_issue_id": "y", "type": "blocks", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r2", "issue_id": "z", "related_issue_id": "x", "type": "blocks", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r3", "issue_id": "d", "related_issue_id": "y", "type": "duplicate", "created_at": "2026-12-03T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func relationFlagsCountOnlyOpenBlockers() throws {
    let ws = try hierarchyFixture()
    // x blocks y (both open); z is done, so it blocks nothing any more.
    #expect(ws.relationFlags.blocked == ["y"])
    #expect(ws.relationFlags.blocking == ["x"])
    // The flags follow the replica: once x is done, y is no longer blocked.
    ws.setState(["x"], "s-done")
    #expect(ws.relationFlags.blocked.isEmpty && ws.relationFlags.blocking.isEmpty)
    #expect(ws.canonical(of: "d")?.id == "y")
    #expect(ws.canonical(of: "y") == nil)
    #expect(ws.teams["t1"]?.autoCloseParent == true && ws.teams["t1"]?.autoCloseChildren == false)
}

@MainActor @Test func subIssueDefaultsMatchTheServer() throws {
    let ws = try hierarchyFixture()
    let d = try #require(ws.subIssueDefaults(parent: "par"))
    #expect(d == .init(teamId: "t1", priority: .high, projectId: "p1", cycleId: "cy1", assigneeId: "u1"))
    // Someone else's parent: no assignee. A finished cycle is not inherited.
    ws.meId = "u2"
    #expect(ws.subIssueDefaults(parent: "par")?.assigneeId == nil)
    ws.setCycle(["par"], "cy0")
    #expect(ws.subIssueDefaults(parent: "par")?.cycleId == nil)
}

@MainActor @Test func pastedLinesBecomeTitles() {
    #expect(Workspace.batchTitles("Design the API\n\n- Write tests\n* Ship it\n1. Number one\n2) Two\n[ ] Box\n   \n") ==
            ["Design the API", "Write tests", "Ship it", "Number one", "Two", "Box"])
    #expect(Workspace.batchTitles("One title") == ["One title"])
    #expect(Workspace.batchTitles("2026 plan").first == "2026 plan", "a number not followed by . or ) stays")
}

/// A single typed title is used exactly as typed (trimmed): nothing that looks like a list
/// marker or a version number is removed. Only a real list of several lines is cleaned up.
@MainActor @Test func aSingleTitleIsKeptAsTyped() {
    for title in ["2.0 migration plan", "10.15 support dropped", "- leading dash title", "1. Numbered on purpose", "* starred", "[ ] box", "3) three"] {
        #expect(Workspace.batchTitles(title) == [title], "\(title)")
        #expect(Workspace.batchTitles("  \(title)  \n") == [title], "a trailing newline is still one title: \(title)")
    }
    // In a list, version-like numbers stay; only "N. " / "N) " followed by a space is a marker.
    #expect(Workspace.batchTitles("2.0 migration plan\n10.15 support dropped\n3.Ship") == ["2.0 migration plan", "10.15 support dropped", "3.Ship"])
    #expect(Workspace.batchTitles("1. First\n2) Second\n- Third") == ["First", "Second", "Third"])
}

/// Return in the composer's title submits (macOS and iOS): a change that only inserts one line
/// break is a Return; anything else (typing, a multi-line paste) is an edit.
@MainActor @Test func returnInTheTitleSubmitsAndPasteKeepsLines() {
    #expect(Workspace.composerTitleChange(from: "Fix login", to: "Fix login\n") == .submit("Fix login"))
    #expect(Workspace.composerTitleChange(from: "Fix login", to: "Fix\n login") == .submit("Fix login"), "Return with the caret mid-title")
    #expect(Workspace.composerTitleChange(from: "", to: "\n") == .submit(""))
    #expect(Workspace.composerTitleChange(from: "Fix", to: "Fix l") == .edit("Fix l"))
    #expect(Workspace.composerTitleChange(from: "", to: "One\nTwo\nThree") == .edit("One\nTwo\nThree"), "a paste keeps its lines")
    #expect(Workspace.composerTitleChange(from: "One", to: "One\nTwo") == .edit("One\nTwo"))
    #expect(Workspace.composerTitleChange(from: "A\nB", to: "A\nB\n") == .submit("A\nB"), "Return after a pasted list submits the list")
}

@MainActor @Test func duplicatingCopiesPropertiesAndOptionallyChildren() throws {
    let ws = try hierarchyFixture()
    let before = ws.issues.count
    let copy = try #require(ws.duplicateIssue("c1", includeChildren: false))
    #expect(ws.issues.count == before + 1)
    let c = try #require(ws.issues[copy])
    #expect(c.title == "First" && c.parentId == "par" && c.priority == .low && c.stateId == "s-todo")
    #expect(ws.subIssues(of: copy).isEmpty)

    // On a fresh replica (the copy above would be a fourth child): the whole tree.
    let fresh = try hierarchyFixture()
    let tree = try #require(fresh.duplicateIssue("par", includeChildren: true))
    #expect(fresh.issues.count == before + 5, "the parent, three children and the grandchild")
    let p = try #require(fresh.issues[tree])
    #expect(p.labelIds == ["l1"] && p.projectId == "p1" && p.cycleId == "cy1" && p.estimate == 3 && p.assigneeId == "u1" && p.parentId == nil)
    let kids = fresh.subIssues(of: tree)
    #expect(Set(kids.map(\.title)) == ["First", "Second", "Third"])
    #expect(kids.map(\.title) == fresh.subIssues(of: "par").map(\.title), "the copies keep the originals' order")
    let creates0 = fresh.store.outbox().filter { $0.kind == "create" && $0.entity == Issue.entity }
    #expect(creates0.first?.id == tree, "the top copy is created (and numbered) first")
    #expect(Array(creates0.dropFirst().prefix(3).map { fresh.issues[$0.id]?.title }) == fresh.subIssues(of: "par").map(\.title),
            "children copies are created top to bottom, so their numbers read in list order")
    let firstCopy = try #require(kids.first { $0.title == "First" })
    #expect(fresh.subIssues(of: firstCopy.id).map(\.title) == ["Grandchild"], "grandchildren sit under the copied child")
    #expect(fresh.issues["c1"]?.parentId == "par", "the originals stay where they were")
    // Every copy is sent in the outbox with explicit values, so the server's inheritance does not touch them.
    let creates = fresh.store.outbox().filter { $0.kind == "create" && $0.entity == Issue.entity }
    #expect(creates.count == 5)
    #expect(creates.allSatisfy { $0.data["assignee_id"] != nil && $0.data["project_id"] != nil && $0.data["cycle_id"] != nil })
}

@MainActor @Test func attachingAndDetachingChildren() throws {
    let ws = try hierarchyFixture()
    let candidates = Set(ws.attachCandidates(for: "c1").map(\.id))
    #expect(!candidates.contains("c1") && !candidates.contains("par") && !candidates.contains("g1"), "not itself, an ancestor or a current child")
    #expect(candidates.contains("x") && candidates.contains("c2"))
    ws.attach(["x", "y", "par"], to: "c1")
    #expect(ws.issues["x"]?.parentId == "c1" && ws.issues["y"]?.parentId == "c1")
    #expect(ws.issues["par"]?.parentId == nil, "an ancestor can't go under its own child")
    ws.detachFromParent(["x", "y", "z"])
    #expect(ws.issues["x"]?.parentId == nil && ws.issues["y"]?.parentId == nil)
}

@MainActor @Test func promotingAParentMakesAFlatProject() throws {
    let ws = try hierarchyFixture()
    #expect(ws.promotion(of: "x") == nil, "only an issue with sub-issues")
    let plan = try #require(ws.promotion(of: "par"))
    #expect(plan.name == "Parent" && plan.description == "The plan" && plan.leadId == "u1" && plan.priority == .high && plan.teamIds == ["t1"])
    #expect(Set(plan.issueIds) == ["par", "c1", "c2", "c3", "g1"])
    let pid = try #require(ws.promoteToProject("par"))
    #expect(ws.projects[pid]?.name == "Parent")
    for id in plan.issueIds {
        #expect(ws.issues[id]?.projectId == pid)
        #expect(ws.issues[id]?.parentId == nil, "flat: no parent left")
    }
}

@MainActor @Test func subIssueListHidesFinishedAndOrders() throws {
    let ws = try hierarchyFixture()
    var o = Workspace.SubIssueListOptions()
    #expect(o.hideFinished)
    var list = ws.subIssueList("par", o)
    #expect(list.shown.map(\.id) == ["c1", "c3"] && list.hiddenFinished == 1)
    o.hideFinished = false
    o.order = .priority
    list = ws.subIssueList("par", o)
    #expect(list.shown.map(\.id) == ["c2", "c3", "c1"] && list.hiddenFinished == 0)
    o.order = .status
    #expect(ws.subIssueList("par", o).shown.map(\.id) == ["c3", "c1", "c2"])
    o.order = .updated
    #expect(ws.subIssueList("par", o).shown.map(\.id) == ["c3", "c2", "c1"])
    // Options round-trip as JSON (stored per person on the device).
    o.fields = [.priority, .dueDate]
    let back = try JSONDecoder().decode(Workspace.SubIssueListOptions.self, from: JSONEncoder().encode(o))
    #expect(back == o)
}

@MainActor @Test func subIssueSyncSettingsAreTeamFields() throws {
    let ws = try hierarchyFixture()
    ws.setSubIssueSync(team: "t1", closeChildren: true)
    #expect(ws.teams["t1"]?.autoCloseChildren == true && ws.teams["t1"]?.autoCloseParent == true)
    let sent = ws.store.outbox().last
    #expect(sent?.entity == Team.entity && sent?.data == ["auto_close_children": .bool(true)])
}

/// The sub-issue list settings live in the person's synced `user_preferences` row, so they
/// follow them to every device: hidden-finished by default, one row, updated in place.
@MainActor @Test func subIssueListOptionsFollowThePerson() throws {
    let ws = try hierarchyFixture()
    #expect(ws.subIssueListOptions == .init(), "no row yet: the defaults, finished sub-issues hidden")
    var o = Workspace.SubIssueListOptions()
    o.hideFinished = false
    o.order = .priority
    ws.setSubIssueListOptions(o)
    #expect(ws.subIssueListOptions == o)
    let rows = ws.userPreferences.values.filter { $0.key == Workspace.subIssueListKey }
    #expect(rows.count == 1 && rows.first?.userId == "u1")
    o.fields = [.identifier]
    ws.setSubIssueListOptions(o)
    #expect(ws.userPreferences.count == 1, "updated in place")
    #expect(ws.subIssueListOptions.fields == [.identifier])

    // What another device wrote arrives as a row from the server; missing fields keep their defaults.
    let other = Workspace(store: try LocalStore.inMemory())
    other.meId = "u1"
    other.replaceAll(entities: ["user_preferences": [["id": "p1", "user_id": "u1", "key": "sub_issue_list", "value": ["order": "status"]],
                                                     ["id": "p2", "user_id": "u2", "key": "sub_issue_list", "value": ["order": "created"]]]], seq: 1)
    #expect(other.subIssueListOptions.order == .status)
    #expect(other.subIssueListOptions.hideFinished, "a field the row leaves out keeps its default")
    other.meId = "u3"
    #expect(other.subIssueListOptions == .init(), "only my own row counts")
}

/// PROP-37: settings an older build kept on one device (UserDefaults JSON) move into the
/// person's synced row once, unless they already have one; the device copy then goes.
@MainActor @Test func deviceSubIssueListSettingsMoveIntoTheSyncedRow() throws {
    let legacy = Data(#"{"hideFinished":false,"order":"priority","fields":["identifier","priority"]}"#.utf8)
    let ws = try hierarchyFixture()
    #expect(ws.deviceSubIssueListKey() == "subIssueOptions.u1")
    #expect(!ws.adoptDeviceSubIssueListOptions(legacy, synced: false), "kept until the replica is synced")
    #expect(ws.userPreferences.isEmpty)
    #expect(ws.adoptDeviceSubIssueListOptions(legacy, synced: true))
    #expect(ws.subIssueListOptions.order == .priority && !ws.subIssueListOptions.hideFinished)
    #expect(ws.subIssueListOptions.fields == [.identifier, .priority])
    let sent = ws.store.outbox().last
    #expect(sent?.entity == UserPreference.entity && sent?.kind == "create")

    // A synced row already exists: it wins, and the device copy is dropped without a write.
    let other = Workspace(store: try LocalStore.inMemory())
    other.meId = "u1"
    other.replaceAll(entities: ["user_preferences": [["id": "p1", "user_id": "u1", "key": "sub_issue_list", "value": ["order": "status"]]]], seq: 1)
    #expect(other.adoptDeviceSubIssueListOptions(legacy, synced: true))
    #expect(other.subIssueListOptions.order == .status)
    #expect(other.store.outbox().isEmpty)
    // Defaults saved on the device need no row; unreadable data is dropped.
    let fresh = Workspace(store: try LocalStore.inMemory())
    fresh.meId = "u1"
    #expect(fresh.adoptDeviceSubIssueListOptions(Data(#"{"hideFinished":true}"#.utf8), synced: true))
    #expect(fresh.adoptDeviceSubIssueListOptions(Data("nope".utf8), synced: true))
    #expect(fresh.userPreferences.isEmpty && fresh.store.outbox().isEmpty)
}
