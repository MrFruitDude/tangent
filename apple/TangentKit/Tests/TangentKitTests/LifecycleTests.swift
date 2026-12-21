import Foundation
import Testing
@testable import TangentKit

/// Two teams with the default workflow, labels in each, a project for ENG only.
@MainActor
private func lifecycleFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    func states(_ team: String) -> [Row] {
        [("back", "Backlog", "backlog", 1), ("todo", "Todo", "unstarted", 2), ("prog", "In Progress", "started", 3),
         ("rev", "In Review", "started", 4), ("done", "Done", "completed", 5), ("can", "Canceled", "canceled", 6)].map { id, name, type, pos in
            ["id": .string("\(team)-\(id)"), "team_id": .string(team), "name": .string(name), "type": .string(type), "position": .number(Double(pos))]
        }
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D"]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering", "issue_seq": 2], ["id": "app", "key": "APP", "name": "Apps", "issue_seq": 5]],
        "workflow_states": states("eng") + states("app"),
        "labels": [
            ["id": "bug", "name": "Bug"],
            ["id": "eng-back", "team_id": "eng", "name": "Backend"],
            ["id": "app-back", "team_id": "app", "name": "backend"],
            ["id": "eng-infra", "team_id": "eng", "name": "Infra"],
        ],
        "projects": [["id": "p", "name": "Engine", "team_ids": ["eng"], "status": "started"]],
        "issues": [
            ["id": "i1", "team_id": "eng", "number": 1, "title": "Sync engine", "state_id": "eng-rev", "priority": 2, "sort_order": 2,
             "label_ids": ["bug", "eng-back", "eng-infra"], "project_id": "p"],
            ["id": "i2", "team_id": "eng", "number": 2, "title": "Board view", "state_id": "eng-todo", "priority": 1, "sort_order": 1, "label_ids": []],
        ],
    ], seq: 10)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func deletingTrashesAndUndoRestores() throws {
    let ws = try lifecycleFixture()
    ws.deleteIssues(["i1"])
    #expect(ws.issues["i1"] == nil, "gone from every list")
    #expect(ws.trashedIssues["i1"] != nil)
    #expect(ws.trashed(team: "eng").map(\.id) == ["i1"])
    #expect(ws.store.outbox().last?.data["trashed_at"]?.string != nil, "an update, not a delete: it can come back")
    #expect(ws.undoTitle == "Undo delete")
    #expect(ws.undo() == "Undo delete")
    #expect(ws.issues["i1"]?.title == "Sync engine")
    #expect(ws.trashedIssues["i1"] == nil)
    #expect(!ws.canUndo)
    // Server echo of a trashed row lands in the trash, and days left count down from 30.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i2", kind: "upsert",
                      data: ["id": "i2", "team_id": "eng", "number": 2, "title": "Board view", "state_id": "eng-todo", "trashed_at": "2026-12-01T00:00:00.000Z"])])
    let t = try #require(ws.trashedIssues["i2"])
    #expect(ws.daysLeftInTrash(t, now: Dates.parse("2026-12-08T00:00:00.000Z")!) == 23)
    ws.restoreIssues(["i2"])
    #expect(ws.issues["i2"] != nil)
}

@MainActor
@Test func bulkEditsUndoPerIssue() throws {
    let ws = try lifecycleFixture()
    ws.setPriority(["i1", "i2"], .urgent)
    #expect(ws.issues["i1"]?.priority == .urgent && ws.issues["i2"]?.priority == .urgent)
    #expect(ws.undoTitle == "Undo priority change of 2 issues")
    ws.undo()
    #expect(ws.issues["i1"]?.priority == .high)
    #expect(ws.issues["i2"]?.priority == .urgent, "it was urgent before")
    // Text edits belong to the text field's own undo.
    ws.updateIssues(["i1"], ["title": "Renamed"])
    #expect(!ws.canUndo)
    // Archiving is undoable too; archived issues leave lists but stay on the archive page.
    ws.archiveIssues(["i2"])
    #expect(ws.archivedIssues(team: "eng").map(\.id) == ["i2"])
    #expect(ws.groupedByState(IssueFilter(teamId: "eng")).flatMap(\.issues).map(\.id) == ["i1"])
    #expect(ws.undo() == "Undo archive")
    #expect(ws.archivedIssues(team: "eng").isEmpty)
}

@MainActor
@Test func movingToAnotherTeamMapsLikeTheServerAndUndoMovesBack() throws {
    let ws = try lifecycleFixture()
    let fields = ws.moveFields(ws.issues["i1"]!, to: "app")
    #expect(fields["state_id"] == "app-rev", "same type, same name")
    #expect(fields["label_ids"] == .array(["bug", "app-back"]), "workspace label kept, team label mapped by name, the rest dropped")
    #expect(fields["project_id"] == .null && fields["milestone_id"] == .null, "the project does not include APP")
    #expect(ws.moveTargets(for: ["i1"]).map(\.key) == ["APP"])

    ws.moveIssues(["i1"], toTeam: "app")
    let moved = try #require(ws.issues["i1"])
    #expect(moved.teamId == "app" && moved.stateId == "app-rev")
    #expect(ws.identifier(moved) == "APP-…", "the server assigns the number")
    #expect(ws.undoTitle == "Undo move to APP")
    // The server's answer: new number, old identifier kept; both keys open it.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i1", kind: "upsert",
                      data: ["id": "i1", "team_id": "app", "number": 6, "title": "Sync engine", "state_id": "app-rev",
                             "label_ids": ["bug", "app-back"], "previous_identifiers": ["ENG-1"]])])
    #expect(ws.issue(forKey: "APP-6")?.id == "i1")
    #expect(ws.issue(forKey: "eng-1")?.id == "i1", "old identifiers keep working")
    #expect(ws.issue(forKey: "ENG1")?.id == "i1")

    ws.undo()
    let back = try #require(ws.issues["i1"])
    #expect(back.teamId == "eng" && back.stateId == "eng-rev" && back.projectId == "p")
    #expect(back.labelIds == ["bug", "eng-back", "eng-infra"])
}

@MainActor
@Test func recurringSeriesFromAnIssue() throws {
    let ws = try lifecycleFixture()
    let cal = Calendar(identifier: .gregorian)
    let start = cal.date(from: DateComponents(year: 2027, month: 1, day: 31))!
    #expect(Workspace.day(Workspace.nextDate(after: start, every: 1, unit: .month, calendar: cal), calendar: cal) == "2027-02-28")
    #expect(Workspace.day(Workspace.nextDate(after: start, every: 2, unit: .week, calendar: cal), calendar: cal) == "2027-02-14")
    ws.updateIssues(["i2"], ["due_date": "2027-02-03"])
    let id = try #require(ws.makeRecurring("i2", every: 1, unit: .week, from: start))
    let r = try #require(ws.recurringIssues[id])
    #expect(r.title == "Board view" && r.teamId == "eng" && r.sourceIssueId == "i2")
    #expect(r.startsOn == "2027-02-07", "the next one is a week later")
    #expect(r.dueInDays == 3, "due three days after its date, like the original")
    #expect(r.cadence == "Every week")
    #expect(ws.issues["i2"]?.recurringId == id)
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "recurring_issues" && m.data["source_issue_id"] == "i2" && m.data["unit"] == "week")
    ws.setRecurringPaused(id, true)
    #expect(ws.recurringIssues[id]?.paused == true)
    #expect(ws.recurring(team: "eng").map(\.id) == [id])
    ws.deleteRecurring(id)
    #expect(ws.recurringIssues[id] == nil)
}

@MainActor
@Test func autoCloseSettingsAndArchivePageLists() throws {
    let ws = try lifecycleFixture()
    #expect(ws.autoCloseState(team: "eng")?.id == "eng-can", "the first canceled status by default")
    ws.setAutoClose(team: "eng", months: 3, stateId: .some("eng-done"))
    #expect(ws.teams["eng"]?.autoCloseMonths == 3)
    #expect(ws.autoCloseState(team: "eng")?.id == "eng-done")
    ws.setAutoArchive(team: "eng", months: 6)
    #expect(ws.teams["eng"]?.autoArchiveMonths == 6)
    #expect(Workspace.monthsTitle(0) == "Never" && Workspace.monthsTitle(1) == "1 month")
    ws.apply(ops: [
        Op(seq: 11, entity: "cycles", id: "c1", kind: "upsert",
           data: ["id": "c1", "team_id": "eng", "number": 1, "starts_at": "2026-11-01T00:00:00.000Z", "ends_at": "2026-11-15T00:00:00.000Z", "completed_at": "2026-11-15T00:00:00.000Z"]),
        Op(seq: 12, entity: "projects", id: "p", kind: "upsert",
           data: ["id": "p", "name": "Engine", "team_ids": ["eng"], "status": "completed", "completed_at": "2026-11-20T00:00:00.000Z"]),
    ])
    #expect(ws.pastCycles(team: "eng").map(\.id) == ["c1"])
    #expect(ws.archivedProjects(team: "eng").isEmpty, "closed is not archived")
}

@MainActor
@Test func historyReadsTeamMovesAndHidesTheMatchingStatusSwap() throws {
    let ws = try lifecycleFixture()
    func e(_ field: String, _ from: JSON?, _ to: JSON?) -> String? {
        ws.describe(HistoryEntry(kind: "changed", at: "2026-11-02T10:00:00.000Z", actorId: "u1", field: field, from: from, to: to))
    }
    #expect(e("team_id", "eng", "app") == "moved the issue from Engineering to Apps")
    #expect(e("state_id", "eng-todo", "app-todo") == nil, "same status, other team: nothing to say")
    #expect(e("state_id", "eng-todo", "app-prog") == "changed status from Todo to In Progress")
    let n = try #require(InboxNotification(row: ["id": "n", "user_id": "u1", "actor_id": "system-tangent", "kind": "auto_archived", "issue_id": "i1", "data": ["months": 3]]))
    #expect(n.kind == .autoArchived)
    #expect(ws.alertText(n).body.hasSuffix("archived the issue: it was closed and untouched for 3 months"))
}

@MainActor
@Test func archivedIssueUpdatesWaitForRestore() throws {
    let ws = try lifecycleFixture()
    ws.archiveIssues(["i1"])
    let pending = ws.pendingCount
    let title = ws.issues["i1"]?.title
    ws.updateIssues(["i1"], ["archived_at": .null, "title": "changed"])
    ws.setPriority(["i1"], .low)
    ws.moveIssues(["i1"], toTeam: "app")
    #expect(ws.pendingCount == pending)
    #expect(ws.issues["i1"]?.title == title)
    #expect(ws.undoTitle == "Undo archive")
    ws.setPriority(["i1", "i2"], .low)
    #expect(ws.issues["i1"]?.priority == .high)
    #expect(ws.issues["i2"]?.priority == .low)
    ws.trashIssues(["i1"])
    ws.restoreIssues(["i1"])
    #expect(ws.issues["i1"]?.archivedAt != nil)
    ws.unarchiveIssues(["i1"])
    ws.updateIssues(["i1"], ["title": "changed"])
    #expect(ws.issues["i1"]?.title == "changed")
}

@Test func deletedPageUsesTheServerRetentionWindow() throws {
    let page = try JSONDecoder().decode(DeletedTeamPage.self, from: Data(#"{"id":"ticket","title":"Plan","page_count":2,"deleted_at":"2026-12-01T12:00:00.000Z"}"#.utf8))
    #expect(page.pageCount == 2)
    let deleted = try #require(Dates.parse(page.deletedAt))
    #expect(page.daysLeft(now: deleted) == 30)
    #expect(page.daysLeft(now: deleted.addingTimeInterval(30 * 86400 - 1)) == 1)
    #expect(page.daysLeft(now: deleted.addingTimeInterval(30 * 86400)) == 0)
}

@MainActor
@Test func cycleRestorationRequiresManagementAndPreservesCompletedHistory() throws {
    let ws = try lifecycleFixture()
    let row: Row = ["id": "old", "team_id": "eng", "number": 2, "name": "Beta", "starts_at": "2026-09-01T00:00:00Z",
                    "ends_at": "2026-09-08T00:00:00Z", "completed_at": "2026-09-08T00:00:00Z", "archived_at": "2026-11-08T00:00:00Z"]
    ws.apply(ops: [Op(seq: 11, entity: "cycles", id: "old", kind: "upsert", data: row)])
    #expect(ws.cycles(team: "eng").isEmpty && ws.pastCycles(team: "eng").isEmpty)
    #expect(ws.archivedCycles(team: "eng").map(\.id) == ["old"])
    #expect(ws.archivedCycles(team: "app").isEmpty)
    ws.renameCycle("old", "Changed")
    ws.setCycleDescription("old", "Changed")
    ws.setCycle(["i1"], "old")
    ws.endCycleToday("old")
    #expect(ws.createCycleDocument(cycleId: "old", title: "Changed") == nil)
    #expect(ws.addCycleLink(cycleId: "old", url: "https://example.org/").isEmpty)
    ws.restoreCycle("old")
    #expect(ws.pendingCount == 0 && ws.cycles["old"]?.archivedAt != nil)
    ws.apply(ops: [Op(seq: 12, entity: "team_members", id: "m", kind: "upsert",
                      data: ["id":"m", "team_id":"eng", "user_id":"u1", "role":"owner"])])
    ws.restoreCycle("old")
    ws.restoreCycle("old")
    #expect(ws.pendingCount == 1)
    #expect(ws.archivedCycles(team: "eng").isEmpty && ws.pastCycles(team: "eng").first?.name == "Beta")
    #expect(ws.cycles["old"]?.completedAt == Dates.parse(row["completed_at"]?.string))
    ws.renameCycle("old", "Beta recap")
    #expect(ws.cycles["old"]?.displayName == "Beta recap")
}

@MainActor
@Test func archivedCycleReferencesRemainVisibleOnlyToTheHistoricalIssueList() throws {
    let ws = try lifecycleFixture()
    let today = Date()
    let row: Row = ["id":"paused", "team_id":"eng", "number":3, "starts_at": .from(today.addingTimeInterval(100)),
                    "ends_at":.from(today.addingTimeInterval(3600)), "archived_at":.from(today)]
    ws.apply(ops: [Op(seq: 11, entity: "cycles", id: "paused", kind: "upsert", data: row)])
    #expect(ws.nextCycle(team: "eng") == nil)
    #expect(ws.currentCycle(team: "eng", now: today.addingTimeInterval(200)) == nil)
    #expect(ws.cycleGraph("paused")?.frozen == true)
    var issue = try #require(ws.rawRow("issues", "i1"))
    issue["cycle_id"] = "paused"
    issue["archived_at"] = .from(today)
    issue["archive_ref"] = true
    ws.apply(ops: [Op(seq: 12, entity: "issues", id: "i1", kind: "upsert", data: issue)])
    let i = try #require(ws.issues["i1"])
    var filter = IssueFilter(teamId: "eng")
    #expect(!filter.matches(i, in: ws))
    filter.includesArchived = true
    #expect(filter.matches(i, in: ws))
}

@MainActor
@Test func hidingACycleDoesNotInventAPause() throws {
    let ws = try lifecycleFixture()
    let first = try #require(Dates.parse("2026-10-05T00:00:00Z"))
    for n in 1...3 {
        var row: Row = ["id":.string("c\(n)"), "number":.number(Double(n)), "team_id":"eng",
                        "starts_at":.from(first.addingTimeInterval(Double(n - 1) * 604800)),
                        "ends_at":.from(first.addingTimeInterval(Double(n) * 604800))]
        if n == 2 { row["archived_at"] = .from(Date()) }
        ws.apply(ops: [Op(seq: 10 + n, entity: "cycles", id: "c\(n)", kind: "upsert", data: row)])
    }
    #expect(ws.cycles(team: "eng").count == 2)
    #expect(ws.cycleGaps(team: "eng").isEmpty)
}

@MainActor
@Test func initiativeArchiveAndRecoveryKeepTheTreeAndProjectScope() throws {
    let ws = try lifecycleFixture()
    let id = try #require(ws.createInitiative(name: "Launch"))
    let child = try #require(ws.createInitiative(name: "QA", parentId: id))
    let link = try #require(ws.addProject("p", toInitiative: id))
    ws.archiveInitiative(id)
    #expect(ws.initiatives[id] == nil && ws.parentIds(of: child).isEmpty)
    #expect(ws.inactiveInitiatives(team: "eng", deleted: false).map(\.id) == [id])
    #expect(ws.inactiveInitiatives(team: "app", deleted: false).isEmpty)
    #expect(ws.inactiveInitiatives(team: "eng", deleted: true).isEmpty)
    let pending = ws.store.outbox().count
    ws.submit([Mutation(entity: "initiative_projects", id: link, kind: "delete")])
    #expect(ws.store.outbox().count == pending)
    ws.restoreInitiative(id)
    #expect(ws.parentIds(of: child) == [id])
    #expect(ws.projects(inInitiative: id).map(\.id) == ["p"])
    ws.setInitiativeLeadTeam(id, "app")
    ws.deleteInitiative(id)
    #expect(ws.store.outbox().last?.kind == "update")
    #expect(ws.inactiveInitiatives(team: "eng", deleted: true).isEmpty)
    let deleted = try #require(ws.inactiveInitiatives(team: "app", deleted: true).first)
    #expect(ws.daysUntilPurge(deleted, now: try #require(deleted.deletedAt).addingTimeInterval(29 * 86400)) == 1)
    ws.restoreInitiative(id)
    #expect(ws.initiatives[id]?.name == "Launch")
    #expect(ws.inactiveInitiatives.isEmpty)
    // Settle local creates first so they are not replayed over the server's purge.
    ws.store.removeFromOutbox(Set(ws.store.outbox().map(\.mutation_id)))
    ws.apply(ops: [Op(seq: 12, entity: "initiatives", id: id, kind: "delete", data: nil)])
    #expect(ws.initiatives[id] == nil && ws.inactiveInitiatives[id] == nil)
}

@MainActor
@Test func archivedProjectRejectsCompoundEditsUntilRestored() throws {
    let ws = try lifecycleFixture()
    ws.apply(ops: [
        Op(seq: 11, entity: "projects", id: "p", kind: "upsert",
           data: ["id":"p", "name":"Engine", "team_ids":["eng"], "status":"completed", "archived_at":"2026-12-01T00:00:00.000Z"]),
        Op(seq: 12, entity: "milestones", id: "m", kind: "upsert", data: ["id":"m","name":"Beta","project_id":"p"])
    ])
    ws.updateProject("p", ["status":"started"])
    ws.updateProject("p", ["archived_at":.null, "name":"Changed"])
    ws.submit([Mutation(entity: "issues", id: "i1", kind: "update", data: ["title":"Oops"]),
               Mutation(entity: "milestones", id: "m", kind: "delete")])
    ws.updateIssues(["i1"], ["project_id":"p"])
    #expect(ws.store.outbox().isEmpty)
    #expect(ws.milestones["m"]?.name == "Beta" && ws.issues["i1"]?.title == "Sync engine")
    ws.unarchiveProject("p")
    ws.updateProject("p", ["name":"Restored"])
    #expect(ws.projects["p"]?.name == "Restored")
    #expect(ws.store.outbox().count == 2)
}
