import Foundation
import Testing
@testable import TangentKit

/// Four initiatives across the overview's lists, two projects in the active one, an update, and
/// discussion threads, as the server sends them.
@MainActor
private func initiativesFixture(me: String = "u1") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Gus Guest", "role": "guest", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "health": "at_risk"],
            ["id": "p2", "name": "Docs", "status": "started", "team_ids": ["t1"]],
            ["id": "p3", "name": "Website", "status": "planned", "team_ids": ["t1"]],
        ],
        "initiatives": [
            ["id": "i1", "name": "Ship native apps", "identifier": "I-1", "number": 1, "status": "active", "priority": 2, "owner_id": "u1",
             "target_date": "2027-03-31", "target_date_resolution": "quarter", "health": "on_track", "last_update_at": "2026-01-04T10:00:00.000Z",
             "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i2", "name": "Launch", "identifier": "I-2", "status": "planned", "priority": 1, "owner_id": "u2", "sort_order": 2,
             "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "i3", "name": "Ideas", "identifier": "I-3", "status": "proposed", "priority": 0, "sort_order": 3, "parent_id": "i2",
             "created_at": "2026-12-03T00:00:00.000Z"],
            ["id": "i4", "name": "Foundations", "identifier": "I-4", "status": "done", "completed_at": "2026-12-05T00:00:00.000Z",
             "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "i5", "name": "Dropped", "identifier": "I-5", "status": "canceled", "canceled_at": "2026-12-06T00:00:00.000Z",
             "created_at": "2026-11-01T00:00:00.000Z"],
        ],
        "initiative_projects": [
            ["id": "l1", "initiative_id": "i1", "project_id": "p2", "sort_order": 2],
            ["id": "l2", "initiative_id": "i1", "project_id": "p1", "sort_order": 1],
            ["id": "l3", "initiative_id": "i2", "project_id": "p1", "sort_order": 1],
        ],
        "initiative_updates": [
            ["id": "iu1", "initiative_id": "i1", "user_id": "u1", "health": "at_risk", "body": "Old", "created_at": "2026-01-01T10:00:00.000Z"],
            ["id": "iu2", "initiative_id": "i1", "user_id": "u1", "health": "on_track", "body": "Better", "created_at": "2026-01-04T10:00:00.000Z"],
        ],
        "comments": [
            ["id": "d1", "project_id": "p1", "user_id": "u2", "body": "Cut scope?", "created_at": "2026-01-02T10:00:00.000Z"],
            ["id": "d2", "project_id": "p1", "user_id": "u1", "body": "Yes", "parent_id": "d1", "created_at": "2026-01-02T11:00:00.000Z"],
            ["id": "d3", "initiative_id": "i1", "user_id": "u2", "body": "Which quarter?", "resolved_at": "2026-01-03T10:00:00.000Z",
             "resolved_by": "u1", "created_at": "2026-01-02T12:00:00.000Z"],
            ["id": "d4", "initiative_update_id": "iu2", "user_id": "u2", "body": "Nice", "created_at": "2026-01-04T11:00:00.000Z"],
        ],
        "reactions": [["id": "r1", "initiative_update_id": "iu2", "user_id": "u2", "emoji": "🎉", "created_at": "2026-01-04T11:00:00.000Z"]],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "discussion_comment", "initiative_id": "i1", "comment_id": "d3",
             "created_at": "2026-01-02T12:00:00.000Z"],
            ["id": "n2", "user_id": "u1", "kind": "initiative_update_reminder", "initiative_id": "i1", "created_at": "2026-01-11T10:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func initiativesDecodeWithTheirIdentifierStatusAndProperties() throws {
    let ws = try initiativesFixture()
    let i = try #require(ws.initiatives["i1"])
    #expect(i.identifier == "I-1" && i.number == 1)
    #expect(i.status == .active && i.priority == .high && i.ownerId == "u1")
    #expect(i.targetDate == "2027-03-31" && i.targetResolution == .quarter)
    #expect(i.health == .onTrack && i.lastUpdateAt != nil)
    #expect(ws.initiatives["i3"]?.parentId == "i2")
    #expect(InitiativeStatus.allCases.map(\.title) == ["Proposed", "Planned", "Active", "Completed", "Canceled"])
}

@MainActor @Test func theOverviewSplitsIntoActivePlannedAndCompleted() throws {
    let ws = try initiativesFixture()
    let sections = ws.initiativeSections
    #expect(sections.map(\.section) == [.active, .planned, .completed])
    #expect(sections[0].items.map(\.id) == ["i1"])
    #expect(sections[1].items.map(\.id) == ["i2", "i3"], "proposed sits with planned; urgent before no priority")
    #expect(sections[2].items.map(\.id) == ["i5", "i4"], "completed and canceled, most recently closed first")
}

@MainActor @Test func creatingAnInitiativeSendsItsFieldsAndAnOptionalParent() throws {
    let ws = try initiativesFixture()
    let id = try #require(ws.createInitiative(name: "  Grow  ", description: "Why", status: .proposed, priority: .urgent,
                                              targetDate: "2027-06-30", targetResolution: .half, parentId: "i2"))
    let i = try #require(ws.initiatives[id])
    #expect(i.name == "Grow" && i.status == .proposed && i.priority == .urgent && i.ownerId == "u1", "the creator owns it by default")
    #expect(i.parentId == "i2" && i.targetResolution == .half)
    #expect(ws.createInitiative(name: "   ") == nil)
    #expect(ws.pendingCount == 1)
    // A parent cannot be the initiative itself or something inside it.
    #expect(!ws.parentCandidates(forInitiative: "i2").contains { $0.id == "i3" || $0.id == "i2" })
    #expect(ws.parentCandidates(forInitiative: nil).count == 6)
    // Owners are members, never guests.
    #expect(!ws.initiativeOwnerCandidates.contains { $0.id == "u3" })
}

@MainActor @Test func projectsAttachOnceAndListInTheInitiativesOrder() throws {
    let ws = try initiativesFixture()
    #expect(ws.projects(inInitiative: "i1").map(\.id) == ["p1", "p2"])
    #expect(ws.initiatives(forProject: "p1").map(\.id).sorted() == ["i1", "i2"])
    #expect(ws.projectCandidates(forInitiative: "i1").map(\.id) == ["p3"])
    #expect(ws.addProject("p1", toInitiative: "i1") == nil, "already in it")
    #expect(ws.addProject("p3", toInitiative: "i1") != nil)
    #expect(ws.projects(inInitiative: "i1").map(\.id) == ["p1", "p2", "p3"])
    ws.removeProject("p2", fromInitiative: "i1")
    #expect(ws.projects(inInitiative: "i1").map(\.id) == ["p1", "p3"])
    let counts = ws.projectHealthCounts(inInitiative: "i1")
    #expect(counts[.atRisk] == 1 && counts.values.reduce(0, +) == 1, "only started projects count")
}

@MainActor @Test func onlyTheOwnerPostsUpdatesUnlessEveryoneMay() throws {
    let ws = try initiativesFixture()
    #expect(ws.initiativeUpdates(for: "i1").map(\.id) == ["iu2", "iu1"])
    #expect(ws.latestInitiativeUpdate("i1")?.body == "Better")
    let owner = InitiativeSettings(enabled: true)
    #expect(ws.canPostUpdate(on: "i1", settings: owner))
    #expect(!ws.canPostUpdate(on: "i2", settings: owner), "Jonas owns it")
    #expect(ws.canPostUpdate(on: "i2", settings: InitiativeSettings(enabled: true, updatesByAnyone: true)))
    let guest = try initiativesFixture(me: "u3")
    #expect(!guest.canPostUpdate(on: "i1", settings: InitiativeSettings(enabled: true, updatesByAnyone: true)))

    let id = try #require(ws.postInitiativeUpdate("i1", health: .offTrack, body: "Budget cut"))
    #expect(ws.initiatives["i1"]?.health == .offTrack, "the health column follows at once")
    #expect(ws.latestInitiativeUpdate("i1")?.id == id)
    #expect(ws.canEdit(ws.initiativeUpdates["iu2"]!) && ws.canDelete(ws.initiativeUpdates["iu2"]!))
    ws.editInitiativeUpdate("iu2", health: .atRisk)
    #expect(ws.initiativeUpdates["iu2"]?.health == .atRisk && ws.initiativeUpdates["iu2"]?.editedAt != nil)
    let other = try initiativesFixture(me: "u2")
    #expect(!other.canEdit(other.initiativeUpdates["iu2"]!) && other.canDelete(other.initiativeUpdates["iu2"]!), "admins delete, never edit")
    // Comments and reactions on an update.
    #expect(ws.initiativeUpdateComments("iu2").map(\.id) == ["d4"])
    #expect(ws.reactionGroups(on: .initiativeUpdate("iu2")).first?.emoji == "🎉")
    let c = try #require(ws.commentOnInitiativeUpdate("iu2", body: "Thanks"))
    #expect(ws.comments[c]?.initiativeUpdateId == "iu2")
    ws.toggleReaction("👍", on: .initiativeUpdate("iu2"))
    #expect(ws.reactionGroups(on: .initiativeUpdate("iu2")).count == 2)
}

@MainActor @Test func discussionThreadsSitBesideUpdatesAndResolve() throws {
    let ws = try initiativesFixture()
    #expect(ws.threads(on: .project("p1")).map(\.id) == ["d1"])
    #expect(ws.replies(to: "d1").map(\.id) == ["d2"])
    #expect(ws.threads(on: .initiative("i1")).map(\.id) == ["d3"])
    #expect(ws.comments["d3"]?.resolvedAt != nil && ws.comments["d3"]?.resolvedBy == "u1")
    #expect(ws.canResolve(ws.comments["d1"]!) && !ws.canResolve(ws.comments["d2"]!), "replies are not threads")
    #expect(!ws.canResolve(ws.comments["d4"]!), "update comments are not discussions")
    ws.setResolved("d1", true)
    #expect(ws.comments["d1"]?.resolvedAt != nil && ws.comments["d1"]?.resolvedBy == "u1")
    ws.setResolved("d3", false)
    #expect(ws.comments["d3"]?.resolvedAt == nil && ws.comments["d3"]?.resolvedBy == nil)
    let t = try #require(ws.startThread(on: .initiative("i2"), body: " Kickoff? "))
    #expect(ws.comments[t]?.initiativeId == "i2" && ws.comments[t]?.body == "Kickoff?")
    // A reply stays on the thread's target.
    let r = try #require(ws.reply(to: t, body: "Monday"))
    #expect(ws.comments[r]?.initiativeId == "i2" && ws.comments[r]?.parentId == t)
}

@MainActor @Test func initiativeActivityAndAlertsReadAsSentences() throws {
    let ws = try initiativesFixture()
    func a(_ kind: String, field: String? = nil, from: JSON? = nil, to: JSON? = nil, action: String? = nil, project: String? = nil) -> InitiativeActivity {
        InitiativeActivity(kind: kind, at: "2026-01-01T00:00:00.000Z", actorId: "u1", field: field, from: from, to: to, action: action, projectId: project, updateId: nil)
    }
    #expect(ws.describe(a("changed", field: "status", from: "planned", to: "active")) == "changed the status from Planned to Active")
    #expect(ws.describe(a("changed", field: "owner_id", to: "u2")) == "made Jonas Weber the owner")
    #expect(ws.describe(a("project", action: "added", project: "p1")) == "added Sync engine")
    #expect(ws.describe(a("project", action: "removed", project: "p2")) == "removed Docs")
    #expect(ws.describe(a("changed", field: "priority", to: 1)) == "set the priority to Urgent")
    let n1 = try #require(ws.notifications["n1"])
    #expect(n1.kind == .discussionComment && n1.initiativeId == "i1" && n1.kind.isProjectKind)
    #expect(ws.alertText(n1) == ("Ship native apps", "Jonas Weber started a discussion on Ship native apps: Which quarter?"))
    #expect(ws.alertText(ws.notifications["n2"]!).body == "Time to post an update on Ship native apps")
}

@Test func initiativeSettingsCodeAsTheServerSpellsThem() throws {
    let s = try JSONDecoder().decode(InitiativeSettings.self, from: Data(#"{"enabled":true,"updates_by_anyone":false}"#.utf8))
    #expect(s == InitiativeSettings(enabled: true, updatesByAnyone: false))
    let back = String(data: try JSONEncoder().encode(InitiativeSettings(enabled: false, updatesByAnyone: true)), encoding: .utf8) ?? ""
    #expect(back.contains("\"updates_by_anyone\":true"))
}
