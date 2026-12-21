import Foundation
import Testing
@testable import TangentKit

@MainActor
private func planningFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Jonas Weber"]],
        "teams": [[
            "id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 1, "icon": "rocket", "timezone": "Europe/Zurich",
            "cycles_enabled": true, "cycle_duration_weeks": 2, "cycle_start_day": 1, "cycle_cooldown_weeks": 0,
            "upcoming_cycle_count": 2, "previous_keys": ["OLD"],
        ]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "cycles": [
            ["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-11-30T00:00:00.000Z", "ends_at": "2026-12-14T00:00:00.000Z", "created_at": "2026-11-30T00:00:00.000Z"],
            ["id": "c2", "team_id": "t1", "number": 2, "starts_at": "2026-12-14T00:00:00.000Z", "ends_at": "2026-12-28T00:00:00.000Z", "name": "Polish"],
        ],
        "projects": [["id": "p1", "name": "Launch", "status": "started", "team_ids": ["t1"], "lead_id": "u2", "target_date": "2027-01-15", "sort_order": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync", "state_id": "s-done", "cycle_id": "c1", "project_id": "p1", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board", "state_id": "s-todo", "project_id": "p1", "label_ids": []],
        ],
        "issue_subscriptions": [["id": "sub1", "issue_id": "i1", "user_id": "u1"]],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "assigned", "issue_id": "i1", "data": [:], "created_at": "2026-12-07T09:00:00.000Z"],
            ["id": "n2", "user_id": "u1", "actor_id": "u2", "kind": "status", "issue_id": "i1", "created_at": "2026-12-07T10:00:00.000Z",
             "read_at": "2026-12-07T10:05:00.000Z", "data": ["from_state_id": "s-todo", "to_state_id": "s-done"]],
            ["id": "n3", "user_id": "u1", "kind": "comment", "issue_id": "i1", "created_at": "2026-12-07T11:00:00.000Z", "snoozed_until": "2099-01-01T00:00:00.000Z"],
        ],
        "attachments": [["id": "a1", "issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/1", "title": "PR", "metadata": ["state": "open"]]],
        "views": [["id": "v1", "name": "Mine", "team_id": "t1", "owner_id": "u1", "shared": false,
                   "filters": ["match": "all", "conditions": [["field": "assignee", "op": "in", "values": [nil, "u1"]]]],
                   "display": ["layout": "board"]]],
    ], seq: 50)
    return ws
}

private let dec7 = Dates.parse("2026-12-07T12:00:00.000Z")!

@MainActor
@Test func decodesPlanningEntities() throws {
    let ws = try planningFixture()
    let team = try #require(ws.teams["t1"])
    #expect(team.cyclesEnabled && team.cycleDurationWeeks == 2 && team.timezone == "Europe/Zurich" && team.icon == "rocket")
    #expect(ws.team(forKey: "old")?.id == "t1", "former keys resolve")
    #expect(ws.issues["i1"]?.cycleId == "c1")
    #expect(ws.issues["i2"]?.projectId == "p1")
    #expect(ws.currentCycle(team: "t1", now: dec7)?.id == "c1")
    #expect(ws.nextCycle(team: "t1", now: dec7)?.displayName == "Polish")
    #expect(ws.cycles["c1"]?.displayName == "Cycle 1")
    #expect(ws.projects["p1"]?.status == .started)
    #expect(ws.progress(of: "p1") == 0.5)
    #expect(ws.attachments(for: "i1").first?.kind == .pullRequest)
    #expect(ws.isSubscribed("i1") && !ws.isSubscribed("i2"))
}

@MainActor
@Test func savedViewKeepsRawJSON() throws {
    let ws = try planningFixture()
    let view = try #require(ws.views["v1"])
    #expect(!view.shared && view.ownerId == "u1")
    let parsed = FastJSON.parse(Data(view.filtersJSON.utf8))
    #expect(parsed?.object?["match"]?.string == "all")
    #expect(parsed?.object?["conditions"]?.array?.first?.object?["values"]?.array?.first?.isNull == true, "null means no value")
    #expect(view.displayJSON == #"{"layout":"board"}"#)

    let id = ws.createView(name: "Urgent", teamId: "t1", filters: #"{"match":"any","conditions":[]}"#, display: "{}", shared: true)
    let created = try #require(ws.views[id])
    #expect(created.shared && created.filters.object?["match"]?.string == "any" && created.ownerId == "u1")
    #expect(ws.views(team: "t1").map(\.name) == ["Mine", "Urgent"])
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "views" && m.data["shared"] == .bool(true))
}

@MainActor
@Test func inboxActionsQueueMutations() throws {
    let ws = try planningFixture()
    #expect(ws.inbox(now: dec7).map(\.id) == ["n2", "n1"], "newest first; snoozed hidden")
    #expect(ws.inbox(includeSnoozed: true, now: dec7).count == 3)
    #expect(ws.unreadCount(now: dec7) == 1)
    #expect(ws.notifications["n2"]?.data["to_state_id"]?.string == "s-done")

    ws.markAllRead()
    #expect(ws.unreadCount(now: dec7) == 0)
    #expect(ws.store.outbox().count == 2, "only unread ones (n1, n3) are sent")
    ws.markUnread(["n1"])
    #expect(ws.notifications["n1"]?.isUnread == true)
    ws.deleteAllRead()
    #expect(ws.notifications["n2"] == nil && ws.notifications["n3"] == nil && ws.notifications["n1"] != nil)
    #expect(ws.store.outbox().filter { $0.kind == "delete" }.count == 2)
}

@MainActor
@Test func subscriptionsProjectsAndCyclesWrite() throws {
    let ws = try planningFixture()
    ws.unsubscribe("i1")
    #expect(!ws.isSubscribed("i1"))
    ws.subscribe("i2")
    ws.subscribe("i2")
    #expect(ws.isSubscribed("i2"))
    #expect(ws.store.outbox().filter { $0.entity == "issue_subscriptions" }.count == 2, "a second subscribe is a no-op")

    ws.setCycle(["i2"], "c2")
    ws.setProject(["i1"], nil)
    #expect(ws.issues["i2"]?.cycleId == "c2" && ws.issues["i1"]?.projectId == nil)
    let pid = ws.createProject(name: "Next", status: .planned, teamIds: ["t1"], targetDate: "2027-03-01")
    #expect(ws.projects[pid]?.status == .planned && ws.projects[pid]?.teamIds == ["t1"])
    let iid = ws.createIssue(teamId: "t1", title: "In cycle", cycleId: "c1", projectId: pid)
    #expect(ws.issues[iid]?.cycleId == "c1" && ws.issues[iid]?.projectId == pid)
    ws.updateTeam("t1", ["cycles_enabled": false])
    #expect(ws.teams["t1"]?.cyclesEnabled == false)
}

@Test func mentionSyntaxMatchesServer() {
    let md = "Hi [@Maya Chen](tangent://user/u-1) and [@Jo](tangent://user/u_2)!\n"
        + "Not a mention: [Maya](tangent://user/u-3), `[@X](tangent://user/u-4)`\n"
        + "```\n[@Y](tangent://user/u-5)\n```\n"
        + "Again [@Maya](tangent://user/u-1), bad [@Z](tangent://user/has space)"
    #expect(Mention.userIds(in: md) == ["u-1", "u_2"])
    #expect(Mention.markdown(name: "Maya [x]", userId: "u-1") == "[@Maya (x)](tangent://user/u-1)")
    #expect(Mention.userId(fromLink: "tangent://user/abc") == "abc")
}

@Test func uploadedFileMarkdown() throws {
    let json = #"{"id":"f1","url":"/api/files/f1","sha256":"ab","size":3,"content_type":"image/png","filename":"shot.png","created_at":"x"}"#
    let file = try JSONDecoder().decode(UploadedFile.self, from: Data(json.utf8))
    #expect(file.markdown == "![shot.png](/api/files/f1)")
    var pdf = file
    pdf.contentType = "application/pdf"
    pdf.filename = "report.pdf"
    #expect(pdf.markdown == "[report.pdf](/api/files/f1)")
}

@Test func uploadFilenamesAreASCII() {
    #expect(SyncEngine.headerFilename("résumé.pdf") == "r%C3%A9sum%C3%A9.pdf")
    #expect(SyncEngine.headerFilename("a b.png") == "a%20b.png")
}
