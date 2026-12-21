import Foundation
import Testing
@testable import TangentKit

/// Rows shaped like the server's bootstrap (see `docs/sync-protocol.md`).
@MainActor
private func structureFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let iso = ISO8601DateFormatter()
    ws.replaceAll(entities: [
        // A cycle running now, so "Current cycle" can be tested.
        "cycles": [["id": "cy1", "team_id": "t1", "number": 1,
                    "starts_at": .string(iso.string(from: Date().addingTimeInterval(-86_400))), "ends_at": .string(iso.string(from: Date().addingTimeInterval(13 * 86_400)))]],
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "member", "active": false]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 4]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1", "created_at": "2026-12-01T00:00:00.000Z"]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "project_labels": [["id": "pl1", "name": "Platform", "color": "#5E6AD2", "created_at": "2026-12-01T00:00:00.000Z"]],
        "projects": [
            ["id": "p1", "name": "Launch", "status": "started", "team_ids": ["t1"], "icon": "shippingbox", "label_ids": ["pl1"], "sort_order": 1],
            ["id": "p2", "name": "Other", "status": "planned", "team_ids": ["t1"], "icon": "", "sort_order": 2],
        ],
        "milestones": [
            ["id": "m1", "project_id": "p1", "name": "Beta", "target_date": "2027-01-10", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "m2", "project_id": "p1", "name": "GA", "description": nil, "target_date": nil, "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "project_links": [["id": "l1", "project_id": "p1", "label": "Spec", "url": "https://example.com/spec", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync", "state_id": "s-todo", "project_id": "p1", "milestone_id": "m1", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board", "state_id": "s-todo", "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Done one", "state_id": "s-done", "project_id": "p1", "milestone_id": "m1", "label_ids": []],
        ],
        "issue_relations": [
            ["id": "r1", "issue_id": "i1", "related_issue_id": "i2", "type": "blocks", "creator_id": "u1", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r2", "issue_id": "i3", "related_issue_id": "i1", "type": "blocks", "creator_id": "u1", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r3", "issue_id": "i2", "related_issue_id": "i3", "type": "related", "creator_id": "u1", "created_at": "2026-12-03T00:00:00.000Z"],
        ],
        "comments": [
            ["id": "c1", "issue_id": "i1", "user_id": "u2", "body": "Top", "created_at": "2026-12-02T10:00:00.000Z"],
            ["id": "c2", "issue_id": "i1", "user_id": "u1", "body": "Reply", "parent_id": "c1", "created_at": "2026-12-02T11:00:00.000Z"],
        ],
        "thread_subscriptions": [["id": "ts1", "user_id": "u1", "comment_id": "c1", "created_at": "2026-12-02T11:00:00.000Z"]],
        "favorites": [
            ["id": "f1", "user_id": "u1", "kind": "project", "target_id": "p1", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "f2", "user_id": "u1", "kind": "page", "target_id": "inbox", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "f3", "user_id": "u1", "kind": "view", "target_id": "gone", "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func structureRowsDecode() throws {
    let ws = try structureFixture()
    #expect(ws.users["u1"]?.isAdmin == true)
    #expect(ws.users["u2"]?.active == false)
    #expect(ws.projects["p1"]?.labelIds == ["pl1"])
    #expect(ws.projects["p1"]?.icon == "shippingbox")
    #expect(ws.projects["p2"]?.icon == nil, "a blank icon means none")
    #expect(ws.milestones(of: "p1").map(\.name) == ["Beta", "GA"])
    #expect(ws.milestones["m2"]?.targetDate == nil)
    #expect(ws.links(ofProject: "p1").first?.label == "Spec")
    #expect(ws.issues["i1"]?.milestoneId == "m1")
    #expect(ws.comments["c2"]?.parentId == "c1")
    #expect(ws.members(of: "t1").map(\.name) == ["Maya Chen"])
    #expect(ws.myTeamIds == ["t1"])
    let p = ws.milestoneProgress("m1")
    #expect(p.done == 1 && p.total == 2)
}

@MainActor @Test func relationsReadFromBothEnds() throws {
    let ws = try structureFixture()
    let l1 = ws.links(of: "i1")
    #expect(l1.blocking.map(\.id) == ["r1"])
    #expect(l1.blockedBy.map(\.id) == ["r2"])
    #expect(ws.links(of: "i2").blockedBy.map(\.id) == ["r1"])
    #expect(ws.links(of: "i3").related.map(\.id) == ["r3"], "related shows on both ends")
    // i2 is blocked by an open issue; i1 only by a completed one, so it isn't blocked.
    #expect(ws.isBlocked("i2"))
    #expect(!ws.isBlocked("i1"))
    #expect(ws.isBlocking("i1"))
    #expect(!ws.isBlocking("i3"), "a done issue blocks nothing")
    // Duplicates and self-links are refused locally.
    #expect(ws.addRelation(.blocks, from: "i1", to: "i2") == nil)
    #expect(ws.addRelation(.related, from: "i3", to: "i2") == nil, "related has no direction")
    #expect(ws.addRelation(.blocks, from: "i2", to: "i2") == nil)
    let id = try #require(ws.addRelation(.duplicate, from: "i2", to: "i1"))
    #expect(ws.links(of: "i1").duplicates.map(\.id) == [id])
    #expect(ws.links(of: "i2").duplicateOf.map(\.id) == [id])
}

@MainActor @Test func milestoneWritesFollowServerRules() throws {
    let ws = try structureFixture()
    // An issue outside the project joins it in the same write.
    ws.setMilestone(["i2"], "m2")
    let m = try #require(ws.store.outbox().last)
    #expect(m.data["milestone_id"]?.string == "m2")
    #expect(m.data["project_id"]?.string == "p1")
    #expect(ws.issues["i2"]?.projectId == "p1")
    // Moving to another project clears a milestone that doesn't belong there.
    ws.setProject(["i1"], "p2")
    #expect(ws.store.outbox().last?.data["milestone_id"] == .null)
    #expect(ws.issues["i1"]?.milestoneId == nil)
}

@MainActor @Test func favoritesAndThreads() throws {
    let ws = try structureFixture()
    #expect(ws.myFavorites.map(\.id) == ["f2", "f1"], "sorted, missing targets hidden")
    ws.toggleFavorite(.issue, "i2")
    #expect(ws.myFavorites.last?.targetId == "i2")
    ws.toggleFavorite(.project, "p1")
    #expect(ws.favorite(.project, "p1") == nil)
    ws.moveFavorite(ws.favorite(.issue, "i2")!.id, to: 0)
    #expect(ws.myFavorites.first?.targetId == "i2")

    #expect(ws.topLevelComments("i1").map(\.id) == ["c1"])
    #expect(ws.replies(to: "c1").map(\.id) == ["c2"])
    #expect(ws.followsThread("c2"), "a reply's thread is its top-level comment's")
    let r = try #require(ws.reply(to: "c2", body: "Another"))
    #expect(ws.comments[r]?.parentId == "c1", "replying to a reply answers the same thread")
    ws.toggleThreadFollow("c1")
    #expect(!ws.followsThread("c1"))
}

@MainActor @Test func commentsEditByAuthorDeleteByAuthorOrAdmin() throws {
    let ws = try structureFixture()
    let mine = try #require(ws.comments["c2"]), theirs = try #require(ws.comments["c1"])
    #expect(ws.canEdit(mine) && !ws.canEdit(theirs))
    #expect(ws.canDelete(theirs), "the fixture's me is an admin")
    ws.editComment("c1", body: "Not mine")
    #expect(ws.comments["c1"]?.body == "Top", "someone else's comment is not edited")
    ws.editComment("c2", body: "Reply, revised")
    #expect(ws.comments["c2"]?.body == "Reply, revised")
    #expect(ws.store.outbox().last?.data["body"]?.string == "Reply, revised")
    #expect(ws.comments["c2"]?.isEdited == true)
    ws.deleteComment("c1")
    #expect(ws.comments["c1"] == nil)
}

@MainActor @Test func newFiltersAndMilestoneGrouping() throws {
    let fresh = try structureFixture()
    // Milestone grouping: project order, then milestone order, "No milestone" last.
    let base = IssueFilter()
    let groups = fresh.sections(base, display: DisplayOptions(grouping: .milestone))
    #expect(groups.map(\.title) == ["Beta", "No milestone"])
    #expect(groups.first?.issues.map(\.id).sorted() == ["i1", "i3"])
    // Dropping into a milestone section sets it, and the project with it.
    let f = try #require(fresh.fields(moving: fresh.issues["i2"]!, to: .milestone("m2")))
    #expect(f["project_id"]?.string == "p1")
    // Filters.
    func ids(_ c: FilterCondition) -> [String] {
        fresh.issues.values.filter { ViewFilter(conditions: [c]).matches($0, in: fresh) }.map(\.id).sorted()
    }
    #expect(ids(FilterCondition(.milestone, .in, ["m1"])) == ["i1", "i3"])
    #expect(ids(FilterCondition(.milestone, .empty)) == ["i2"])
    #expect(ids(FilterCondition(.relation, .in, ["blocked"])) == ["i2"])
    #expect(ids(FilterCondition(.relation, .in, ["blocking"])) == ["i1"])
    #expect(ids(FilterCondition(.relation, .in, ["related"])) == ["i2", "i3"])
    #expect(ids(FilterCondition(.relation, .empty)) == [])
    #expect(ids(FilterCondition(.subscriber, .empty)).count == 3, "nobody follows anything in this fixture")
    #expect(ids(FilterCondition(.link, .notEmpty)) == [])
}

@MainActor @Test func createIssueKeepsOnlyAMilestoneOfItsProject() throws {
    let ws = try structureFixture()
    let a = ws.createIssue(teamId: "t1", title: "In GA", projectId: "p1", milestoneId: "m2")
    #expect(ws.store.outbox().last?.data["milestone_id"]?.string == "m2")
    #expect(ws.issues[a]?.milestoneId == "m2")
    let b = ws.createIssue(teamId: "t1", title: "Wrong project", projectId: "p2", milestoneId: "m2")
    #expect(ws.store.outbox().last?.data["milestone_id"] == nil)
    #expect(ws.issues[b]?.milestoneId == nil)
}

@MainActor @Test func myIssuesFocusBuckets() throws {
    let ws = try structureFixture()
    // i2 is blocked by open i1; i1's blocker i3 is done, so i1 is plain Todo.
    #expect(ws.focusBucket(ws.issues["i2"]!) == .blocked)
    #expect(ws.focusBucket(ws.issues["i1"]!) == .todo)
    #expect(ws.focusBucket(ws.issues["i3"]!) == .closed)
    // In the current cycle (and not blocked or urgent).
    ws.setCycle(["i1"], "cy1")
    #expect(ws.focusBucket(ws.issues["i1"]!) == .cycle)
    // Urgent wins over every other reason; closed issues never count as urgent.
    ws.setPriority(["i2", "i3"], .urgent)
    #expect(ws.focusBucket(ws.issues["i2"]!) == .urgent)
    #expect(ws.focusBucket(ws.issues["i3"]!) == .closed)
    let groups = ws.sections(IssueFilter(), display: DisplayOptions(grouping: .focus, ordering: .priority))
    #expect(groups.map(\.title) == ["Urgent", "Current cycle", "Done and canceled"])
    // Dropping into Urgent sets the priority; the other buckets aren't settable.
    #expect(ws.fields(moving: ws.issues["i1"]!, to: .focus(.urgent))?["priority"] == .from(Priority.urgent.rawValue))
    #expect(ws.fields(moving: ws.issues["i1"]!, to: .focus(.blocked)) == nil)
}
