import Foundation
import Testing
@testable import TangentKit

/// A project with two updates, comments and reactions on the newer one, as the server sends them.
@MainActor
private func updatesFixture(me: String = "u1") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Rita Diaz", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "lead_id": "u1",
             "health": "at_risk", "last_update_at": "2026-01-18T10:00:00.000Z", "update_staleness": "overdue",
             "update_schedule": ["weeks": 2, "day": 1, "hour": 8], "created_at": "2025-12-01T00:00:00.000Z"],
            ["id": "p2", "name": "Docs", "status": "planned", "team_ids": ["t1"], "created_at": "2025-12-01T00:00:00.000Z"],
            ["id": "p3", "name": "Old", "status": "started", "team_ids": ["t1"], "last_update_at": "2025-12-01T10:00:00.000Z",
             "created_at": "2025-11-01T00:00:00.000Z"],
        ],
        "project_updates": [
            ["id": "up1", "project_id": "p1", "user_id": "u1", "health": "on_track", "body": "Kickoff",
             "diff": ["since": .null, "progress": ["from": .null, "to": 25, "completed": ["from": .null, "to": 1], "scope": ["from": .null, "to": 4]]],
             "created_at": "2026-01-04T10:00:00.000Z"],
            ["id": "up2", "project_id": "p1", "user_id": "u1", "health": "at_risk", "body": "Protocol work **slipped**.",
             "diff": ["since": "2026-01-04T10:00:00.000Z",
                      "progress": ["from": 25, "to": 40, "completed": ["from": 1, "to": 2], "scope": ["from": 4, "to": 5]],
                      "target_date": ["from": "2026-03-01", "to": "2026-03-15", "delay_days": 14],
                      "lead": ["from": "u3", "to": "u1"],
                      "milestones": [["id": "m1", "name": "Alpha 1", "change": "renamed", "from": "Alpha", "to": "Alpha 1"],
                                     ["id": "m1", "name": "Alpha 1", "change": "completed", "from": 1, "to": 2],
                                     ["id": "m2", "name": "Beta", "change": "added"]]],
             "created_at": "2026-01-18T10:00:00.000Z", "edited_at": "2026-01-18T11:00:00.000Z"],
        ],
        "comments": [
            ["id": "c1", "project_update_id": "up2", "user_id": "u2", "body": "What slipped?", "created_at": "2026-01-18T12:00:00.000Z"],
            ["id": "c2", "project_update_id": "up2", "user_id": "u1", "body": "The resume path", "parent_id": "c1", "created_at": "2026-01-18T13:00:00.000Z"],
            ["id": "c3", "issue_id": "i1", "user_id": "u1", "body": "On an issue", "created_at": "2026-01-18T13:00:00.000Z"],
        ],
        "reactions": [
            ["id": "r1", "project_update_id": "up2", "user_id": "u2", "emoji": "👀", "created_at": "2026-01-18T12:00:00.000Z"],
            ["id": "r2", "project_update_id": "up2", "user_id": "u3", "emoji": "🎉", "created_at": "2026-01-18T12:01:00.000Z"],
            ["id": "r3", "project_update_id": "up2", "user_id": "u1", "emoji": "👀", "created_at": "2026-01-18T12:02:00.000Z"],
            ["id": "r4", "comment_id": "c1", "user_id": "u1", "emoji": "👍", "created_at": "2026-01-18T12:03:00.000Z"],
        ],
        "project_subscriptions": [["id": "s1", "project_id": "p1", "user_id": "u1"], ["id": "s2", "project_id": "p1", "user_id": "u2"]],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "update_comment", "project_id": "p1", "project_update_id": "up2",
             "comment_id": "c1", "data": ["thread_id": "c1"], "created_at": "2026-01-18T12:00:00.000Z"],
            ["id": "n2", "user_id": "u1", "kind": "update_reminder", "project_id": "p1", "data": ["due_at": "2026-02-01T08:00:00.000Z", "follow_up": true],
             "created_at": "2026-02-02T08:00:00.000Z"],
            ["id": "n3", "user_id": "u1", "actor_id": "u3", "kind": "project_update", "project_id": "p1", "project_update_id": "up2",
             "data": ["health": "at_risk"], "created_at": "2026-01-18T10:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func projectsCarryHealthStalenessAndSchedule() throws {
    let ws = try updatesFixture()
    let p = try #require(ws.projects["p1"])
    #expect(p.health == .atRisk && p.updateStaleness == .overdue)
    #expect(p.updateSchedule == UpdateSchedule(weeks: 2, day: 1, hour: 8))
    #expect(p.updateSchedule?.title == "Every 2 weeks on Monday at 08:00 UTC")
    #expect(UpdateSchedule.never.title == "Never" && UpdateSchedule(weeks: 1).title == "Every week on Friday at 09:00 UTC")
    #expect(ws.projects["p2"]?.health == nil && ws.projects["p2"]?.updateSchedule == nil, "no update yet, follows the workspace")
    #expect(ws.updates(for: "p1").map(\.id) == ["up2", "up1"], "newest first")
    #expect(ws.latestUpdate("p1")?.health == .atRisk && ws.latestUpdate("p1")?.editedAt != nil)
}

@MainActor @Test func theSummaryReadsAsSentences() throws {
    let ws = try updatesFixture()
    let name = { (id: String) in ws.users[id]?.name ?? "?" }
    #expect(ws.projectUpdates["up1"]?.summary.lines(name: name) == ["Progress 25% (1 of 4 issues done)"])
    let lines = try #require(ws.projectUpdates["up2"]).summary.lines(name: name)
    #expect(lines == [
        "Progress up 15 points to 40% (1 completed, 2 of 5 issues done, scope +1)",
        "Target date delayed 14 days: 2026-03-01 → 2026-03-15",
        "Lead changed from Rita Diaz to Maya Chen",
        "Milestone Alpha renamed to Alpha 1",
        "Milestone Alpha 1 completed",
        "Milestone Beta added",
    ])
}

@MainActor @Test func onlyTheAuthorEditsAndAnAdminMayDelete() throws {
    let mine = try updatesFixture(me: "u1")
    let up = try #require(mine.projectUpdates["up2"])
    #expect(mine.canEdit(up) && mine.canDelete(up))
    let admin = try updatesFixture(me: "u2")
    #expect(!admin.canEdit(up) && admin.canDelete(up))
    let other = try updatesFixture(me: "u3")
    #expect(!other.canEdit(up) && !other.canDelete(up))
    other.editUpdate("up2", body: "hijack")
    other.deleteUpdate("up2")
    #expect(other.store.outbox().isEmpty, "nothing is sent for what the server would refuse")

    mine.editUpdate("up2", health: .offTrack, body: "Off track now")
    let sent = try #require(mine.store.outbox().last)
    #expect(sent.entity == "project_updates" && sent.kind == "update")
    #expect(sent.data["health"] == "off_track" && sent.data["body"] == "Off track now")
    #expect(mine.projectUpdates["up2"]?.health == .offTrack)

    let id = try #require(mine.postUpdate(projectId: "p1", health: .onTrack, body: "Back on track"))
    let post = try #require(mine.store.outbox().last)
    #expect(post.data == ["project_id": "p1", "health": "on_track", "body": "Back on track"])
    #expect(mine.projectUpdates[id]?.userId == "u1" && mine.updates(for: "p1").first?.id == id)
}

@MainActor @Test func commentsOnAnUpdateThreadAndRepliesKeepTheirTarget() throws {
    let ws = try updatesFixture()
    #expect(ws.updateComments("up2").map(\.id) == ["c1"])
    #expect(ws.replies(to: "c1").map(\.id) == ["c2"])
    #expect(ws.updateCommentCount("up2") == 2)
    #expect(ws.comments["c1"]?.issueId == nil && ws.comments["c3"]?.projectUpdateId == nil)
    #expect(ws.comments(for: "i1").map(\.id) == ["c3"], "issue comments are unchanged")

    let reply = try #require(ws.reply(to: "c2", body: "Thanks"))
    let m = try #require(ws.store.outbox().last)
    #expect(m.data["project_update_id"] == "up2" && m.data["parent_id"] == "c1" && m.data["issue_id"] == nil)
    #expect(ws.replies(to: "c1").last?.id == reply)
    _ = ws.reply(to: "c3", body: "Issue reply")
    #expect(ws.store.outbox().last?.data["issue_id"] == "i1" && ws.store.outbox().last?.data["project_update_id"] == nil)

    let top = try #require(ws.commentOnUpdate("up1", body: "First!"))
    #expect(ws.store.outbox().last?.data == ["project_update_id": "up1", "body": "First!"])
    #expect(ws.updateComments("up1").map(\.id) == [top])
    #expect(ws.commentOnUpdate("up1", body: "  ") == nil)
}

@MainActor @Test func reactionsGroupByEmojiAndToggle() throws {
    let ws = try updatesFixture()
    let groups = ws.reactionGroups(on: .projectUpdate("up2"))
    #expect(groups.map(\.emoji) == ["👀", "🎉"], "in the order each first appeared")
    #expect(groups.map(\.count) == [2, 1] && groups.map(\.mine) == [true, false])
    #expect(ws.reactionGroups(on: .comment("c1")).map(\.emoji) == ["👍"])

    ws.toggleReaction("👀", on: .projectUpdate("up2"))
    #expect(ws.store.outbox().last?.kind == "delete" && ws.store.outbox().last?.id == "r3")
    #expect(ws.reactionGroups(on: .projectUpdate("up2")).first?.count == 1)
    ws.toggleReaction("🎉", on: .projectUpdate("up2"))
    let add = try #require(ws.store.outbox().last)
    #expect(add.kind == "create" && add.data == ["project_update_id": "up2", "emoji": "🎉"])
    let party = try #require(ws.reactionGroups(on: .projectUpdate("up2")).last)
    #expect(party.count == 2 && party.mine)
}

@MainActor @Test func followingAProjectToggles() throws {
    let ws = try updatesFixture(me: "u3")
    #expect(!ws.follows(project: "p1"))
    #expect(ws.followers(of: "p1").map(\.name) == ["Jonas Weber", "Maya Chen"])
    ws.toggleFollow(project: "p1")
    #expect(ws.follows(project: "p1") && ws.store.outbox().last?.data == ["project_id": "p1"])
    ws.toggleFollow(project: "p1")
    #expect(!ws.follows(project: "p1"))
}

@MainActor @Test func aProjectFollowsTheWorkspaceScheduleOrItsOwn() throws {
    let ws = try updatesFixture()
    ws.setUpdateSchedule("p2", .never)
    #expect(ws.store.outbox().last?.data == ["update_schedule": ["weeks": 0, "day": 5, "hour": 9]])
    #expect(ws.projects["p2"]?.updateSchedule == .never)
    ws.setUpdateSchedule("p2", nil)
    #expect(ws.store.outbox().last?.data == ["update_schedule": .null] && ws.projects["p2"]?.updateSchedule == nil)
}

@MainActor @Test func filterByLatestUpdateDate() throws {
    let ws = try updatesFixture()
    let all = ws.sortedProjects
    let now = try #require(Dates.parse("2026-01-20T00:00:00.000Z"))
    let names = { (f: LatestUpdateFilter) in ws.projects(all, latestUpdate: f, now: now).map(\.name).sorted() }
    #expect(names(.within(days: 7)) == ["Sync engine"])
    #expect(names(.notWithin(days: 14)) == ["Docs", "Old"], "never updated counts as not updated")
    #expect(names(.never) == ["Docs"])
    #expect(names(.since("2026-01-18")) == ["Sync engine"])
    #expect(names(.since("2026-01-19")) == [])
    #expect(names(.before("2026-01-01")) == ["Docs", "Old"])
    #expect(LatestUpdateFilter.presets.map(\.title).first == "Updated in the last 7 days")
}

@MainActor @Test func anUpdateSharesAsALinkOrMarkdown() throws {
    let ws = try updatesFixture()
    #expect(ws.updateLink("up2") == "tangent://project-update/up2")
    let md = try #require(ws.updateMarkdown("up2"))
    #expect(md.hasPrefix("## Sync engine: At risk\n\n_Maya Chen, 2026-01-18_\n\nProtocol work **slipped**.\n"))
    #expect(md.contains("**Since the last update**\n\n- Progress up 15 points to 40%"))
    #expect(md.contains("- Lead changed from Rita Diaz to Maya Chen\n"))
    #expect(md.hasSuffix("[Open in Tangent](tangent://project-update/up2)\n"))
    #expect(ws.updateMarkdown("missing") == nil)
}

@MainActor @Test func projectAlertsReadAsSentences() throws {
    let ws = try updatesFixture()
    let n1 = try #require(ws.notifications["n1"])
    #expect(n1.kind == .updateComment && n1.projectUpdateId == "up2" && n1.projectId == "p1" && n1.kind.isProjectKind)
    let alert = ws.alertText(n1)
    #expect(alert.title == "Sync engine" && alert.body == "Jonas Weber commented on an update: What slipped?")
    #expect(ws.alertText(try #require(ws.notifications["n2"])).body == "Reminder: Sync engine still needs an update")
    #expect(ws.alertText(try #require(ws.notifications["n3"])).body == "Rita Diaz posted an update on Sync engine: At risk")
    #expect(NotificationKind(rawValue: "project_issue") == .projectIssue && !NotificationKind.projectIssue.isProjectKind)
}

@MainActor @Test func projectHistoryEntriesReadAsSentences() throws {
    let ws = try updatesFixture()
    let json = """
    {"entries": [
      {"kind": "created", "at": "2026-01-04T10:00:00.000Z", "actor_id": "u1"},
      {"kind": "changed", "at": "2026-01-04T11:00:00.000Z", "actor_id": "u1", "field": "target_date", "from": null, "to": "2026-04-01"},
      {"kind": "changed", "at": "2026-01-04T12:00:00.000Z", "actor_id": "u1", "field": "member_ids", "from": [], "to": ["u2", "u3"]},
      {"kind": "changed", "at": "2026-01-04T12:00:00.000Z", "actor_id": "u1", "field": "lead_id", "from": "u3", "to": "u1"},
      {"kind": "milestone", "at": "2026-01-04T13:00:00.000Z", "actor_id": "u1", "action": "renamed", "milestone_id": "m1", "name": "Alpha 1", "from": "Alpha", "to": "Alpha 1"},
      {"kind": "update", "at": "2026-01-04T14:00:00.000Z", "actor_id": "u1", "update_id": "up1", "health": "at_risk"},
      {"kind": "changed", "at": "2026-01-04T15:00:00.000Z", "actor_id": "u1", "field": "update_schedule", "from": null, "to": {"weeks": 0, "day": 5, "hour": 9}}
    ]}
    """
    struct R: Decodable { var entries: [ProjectActivity] }
    let entries = try JSONDecoder().decode(R.self, from: Data(json.utf8)).entries
    #expect(entries.map { ws.describe($0) ?? "-" } == [
        "created the project",
        "set the target date to 2026-04-01",
        "added members Jonas Weber, Rita Diaz",
        "changed the lead from Rita Diaz to Maya Chen",
        "renamed milestone Alpha to Alpha 1",
        "posted an update (At risk)",
        "changed the update reminders from workspace default to Never",
    ])
    #expect(entries[5].updateId == "up1" && Set(entries.map(\.id)).count == entries.count)
}
