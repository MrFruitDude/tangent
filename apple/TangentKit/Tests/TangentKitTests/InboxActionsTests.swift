import Foundation
import Testing
@testable import TangentKit

// INBOX-06/07/08/09/10/11/28: the natural-language time parser, the inbox's tabs, quick filter,
// actor filter, display options, badge count and reminders.

private let utc: Calendar = {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = TimeZone(identifier: "UTC")!
    return c
}()
/// Tuesday 8 December 2026, 14:30 UTC.
private let now = Dates.parse("2026-12-08T14:30:00.000Z")!

private func at(_ s: String) -> Date { Dates.parse(s)! }
private func parse(_ s: String, _ from: Date = now) -> Date? { NaturalTime.parse(s, now: from, calendar: utc) }

@Test func naturalTimeUnderstandsRelativePhrases() {
    #expect(parse("in 2 hours") == at("2026-12-08T16:30:00.000Z"))
    #expect(parse("in 30 minutes") == at("2026-12-08T15:00:00.000Z"))
    #expect(parse("in 2 weeks") == at("2026-12-22T09:00:00.000Z"))
    #expect(parse("for 3 days") == at("2026-12-11T09:00:00.000Z"))
    #expect(parse("for 2 months") == at("2027-02-08T09:00:00.000Z"))
    #expect(parse("a week") == at("2026-12-15T09:00:00.000Z"))
    #expect(parse("In One Quarter") == at("2027-03-08T09:00:00.000Z"))
}

@Test func naturalTimeUnderstandsNamedDays() {
    #expect(parse("tomorrow") == at("2026-12-09T09:00:00.000Z"))
    #expect(parse("tomorrow 3pm") == at("2026-12-09T15:00:00.000Z"))
    #expect(parse("tomorrow at 10:30 am") == at("2026-12-09T10:30:00.000Z"))
    #expect(parse("later today") == at("2026-12-08T18:00:00.000Z"))
    #expect(parse("next week") == at("2026-12-14T09:00:00.000Z"), "the coming Monday")
    #expect(parse("next month") == at("2027-01-01T09:00:00.000Z"))
    #expect(parse("next quarter") == at("2027-01-01T09:00:00.000Z"), "Q4 -> Q1")
    #expect(parse("next quarter", at("2027-02-10T08:00:00.000Z")) == at("2027-04-01T09:00:00.000Z"))
    #expect(parse("next year") == at("2027-01-01T09:00:00.000Z"))
    #expect(parse("friday") == at("2026-12-11T09:00:00.000Z"))
    #expect(parse("next tuesday") == at("2026-12-15T09:00:00.000Z"), "a week out, not today")
    #expect(parse("this weekend") == at("2026-12-12T09:00:00.000Z"))
}

@Test func naturalTimeUnderstandsDatesAndTimes() {
    #expect(parse("Jan 3 10am") == at("2027-01-03T10:00:00.000Z"))
    #expect(parse("jan 3rd") == at("2027-01-03T09:00:00.000Z"))
    #expect(parse("3 January 2028") == at("2028-01-03T09:00:00.000Z"))
    #expect(parse("until march") == at("2027-03-01T09:00:00.000Z"))
    #expect(parse("til dec 24") == at("2026-12-24T09:00:00.000Z"))
    #expect(parse("till Dec 24, 2027 17:00") == at("2027-12-24T17:00:00.000Z"))
    #expect(parse("2027-02-15") == at("2027-02-15T09:00:00.000Z"))
    #expect(parse("dec 1") == at("2027-12-01T09:00:00.000Z"), "already passed this year: next year's")
    #expect(parse("5pm") == at("2026-12-08T17:00:00.000Z"))
    #expect(parse("10am") == at("2026-12-09T10:00:00.000Z"), "passed today: tomorrow")
    #expect(parse("noon") == at("2026-12-09T12:00:00.000Z"))
}

@Test func naturalTimeRefusesPartialOrInvalidPhrases() {
    for s in ["next quar", "next", "in 2", "feb 30", "13pm", "10:7am", "soonish", "", "2026-12-01", "in 2 fortnights", "tomorrow 25:00"] {
        #expect(parse(s) == nil, "\(s)")
    }
}

@Test func naturalTimePresetsAreAllInTheFuture() {
    let p = NaturalTime.presets(now: now, calendar: utc)
    #expect(p.map(\.title) == ["In 1 hour", "Later today", "Tomorrow", "Next week", "In 2 weeks", "Next month"])
    #expect(p.allSatisfy { $0.date > now })
    // Late in the evening there is no "Later today".
    #expect(!NaturalTime.presets(now: at("2026-12-08T22:00:00.000Z"), calendar: utc).map(\.title).contains("Later today"))
}

@MainActor
private func inboxFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Jonas Weber"], ["id": "u3", "name": "Ravi Patel"]],
        "teams": [
            ["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 3],
            ["id": "t2", "key": "OPS", "name": "Operations", "issue_seq": 1],
        ],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
                            ["id": "s-ops", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1]],
        "projects": [["id": "p1", "name": "Launch", "status": "started", "team_ids": ["t1"], "sort_order": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync engine stalls", "state_id": "s-todo", "priority": 1, "assignee_id": "u3", "project_id": "p1", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board polish", "state_id": "s-todo", "priority": 4, "label_ids": []],
            ["id": "i3", "team_id": "t2", "number": 1, "title": "Rotate keys", "state_id": "s-ops", "priority": 0, "label_ids": []],
        ],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "assigned", "issue_id": "i1", "created_at": "2026-12-08T09:00:00.000Z"],
            ["id": "n2", "user_id": "u1", "actor_id": "u2", "kind": "comment", "issue_id": "i1", "created_at": "2026-12-08T10:00:00.000Z", "read_at": "2026-12-08T10:01:00.000Z"],
            ["id": "n3", "user_id": "u1", "actor_id": "u3", "kind": "mention", "issue_id": "i2", "created_at": "2026-12-08T11:00:00.000Z"],
            ["id": "n4", "user_id": "u1", "actor_id": "u3", "kind": "status", "issue_id": "i3", "created_at": "2026-12-08T12:00:00.000Z", "read_at": "2026-12-08T12:01:00.000Z"],
            ["id": "n5", "user_id": "u1", "kind": "reminder", "issue_id": "i3", "created_at": "2026-12-08T13:00:00.000Z", "data": ["remind_at": "2026-12-08T13:00:00.000Z"]],
            ["id": "n6", "user_id": "u1", "actor_id": "u2", "kind": "comment", "issue_id": "i2", "created_at": "2026-12-08T14:00:00.000Z", "snoozed_until": "2026-12-20T09:00:00.000Z"],
            // Back from a snooze: listed where it came back, not where it first arrived.
            ["id": "n7", "user_id": "u1", "actor_id": "u3", "kind": "priority", "issue_id": "i1", "created_at": "2026-12-01T08:00:00.000Z", "data": ["woke_at": "2026-12-08T14:10:00.000Z"]],
        ],
        "reminders": [["id": "r1", "user_id": "u1", "issue_id": "i2", "remind_at": "2026-12-09T09:00:00.000Z"]],
    ], seq: 10)
    return ws
}

@MainActor
@Test func inboxTabsFilterAndOrder() throws {
    let ws = try inboxFixture()
    #expect(ws.inboxItems(now: now).map(\.id) == ["n7", "n5", "n4", "n3", "n2", "n1"], "newest first by when listed; snoozed hidden")
    var o = InboxOptions()
    o.showSnoozed = true
    #expect(Array(ws.inboxItems(options: o, now: now).map(\.id).prefix(2)) == ["n7", "n6"], "snoozed shown when asked")
    o = InboxOptions()
    o.unreadFirst = true
    #expect(ws.inboxItems(options: o, now: now).map(\.id) == ["n7", "n5", "n3", "n1", "n4", "n2"])
    // Priority: assignments, mentions and reminders by default; the choice is mine.
    #expect(ws.inboxItems(tab: .priority, now: now).map(\.id) == ["n5", "n3", "n1"])
    o = InboxOptions()
    o.priorityKinds = [.status]
    #expect(ws.inboxItems(tab: .priority, options: o, now: now).map(\.id) == ["n4"])
}

@MainActor
@Test func inboxQuickFilterMatchesEveryListedProperty() throws {
    let ws = try inboxFixture()
    func q(_ s: String) -> [String] { ws.inboxItems(query: s, now: now).map(\.id) }
    #expect(q("stalls") == ["n7", "n2", "n1"], "issue title")
    #expect(q("TNG-2") == ["n3"], "identifier")
    #expect(q("mentioned") == ["n3"], "notification type")
    #expect(q("ravi") == ["n7", "n2", "n1"], "assignee")
    #expect(q("operations") == ["n5", "n4"], "team name")
    #expect(q("ops") == ["n5", "n4"], "team key")
    #expect(q("launch") == ["n7", "n2", "n1"], "project")
    #expect(q("urgent") == ["n7", "n2", "n1"], "priority")
    #expect(q("board low") == ["n3"], "every word must match")
    #expect(q("nothing like this").isEmpty)
}

@MainActor
@Test func inboxActorFilterAndBulkClear() throws {
    let ws = try inboxFixture()
    let actors = ws.inboxActors(now: now)
    #expect(actors.map(\.name) == ["Jonas Weber", "Ravi Patel", "Tangent"])
    #expect(actors.map(\.count) == [3, 3, 1])
    #expect(ws.inboxItems(actor: "u3", now: now).map(\.id) == ["n7", "n4", "n3"])
    #expect(ws.inboxItems(actor: InboxActor.serverId, now: now).map(\.id) == ["n5"])
    ws.clearInbox(from: "u2", now: now)
    #expect(ws.notifications["n1"] == nil && ws.notifications["n2"] == nil && ws.notifications["n6"] == nil, "snoozed ones too")
    #expect(ws.notifications["n3"] != nil)
    #expect(ws.store.outbox().filter { $0.kind == "delete" }.count == 3)
}

@MainActor
@Test func inboxGroupingAndBadge() throws {
    let ws = try inboxFixture()
    var o = InboxOptions()
    o.grouping = .issue
    let rows = ws.inboxSections(options: o, now: now)[0].entries
    #expect(rows.map(\.id) == ["n7", "n5", "n3"])
    #expect(rows[0].folded == ["n2", "n1"] && rows[0].ids.count == 3)
    o.grouping = .team
    #expect(ws.inboxSections(options: o, now: now).map { $0.title ?? "" } == ["Tangent Core", "Operations"])
    o.grouping = .kind
    #expect(ws.inboxSections(options: o, now: now).map { $0.title ?? "" } == ["Priority changed", "Reminder", "Status changed", "Mentioned you", "New comment", "Assigned to you"])
    // Badge: every unread item, or only priority ones.
    #expect(ws.inboxBadgeCount(now: now) == 4)
    o = InboxOptions()
    o.badge = .priority
    #expect(ws.inboxBadgeCount(options: o, now: now) == 3)
}

@MainActor
@Test func inboxOptionsSyncAsAUserPreference() throws {
    let ws = try inboxFixture()
    #expect(ws.inboxOptions == InboxOptions())
    ws.updateInboxOptions { $0.priorityKinds = [.comment]; $0.unreadFirst = true; $0.fields = [.priority]; $0.badge = .priority; $0.priorityTab = false }
    let o = ws.inboxOptions
    #expect(o.priorityKinds == [.comment] && o.unreadFirst && o.fields == [.priority] && o.badge == .priority && !o.priorityTab)
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "user_preferences" && m.kind == "create" && m.data["key"] == .string("inbox"))
    #expect(m.data["value"]?.object?["priority_kinds"] == .array([.string("comment")]))
    ws.updateInboxOptions { $0.showSnoozed = true }
    #expect(ws.store.outbox().last?.kind == "update")
    #expect(ws.inboxOptions.showSnoozed && ws.inboxOptions.unreadFirst)
}

@MainActor
@Test func remindersScheduleRescheduleAndCancel() throws {
    let ws = try inboxFixture()
    #expect(ws.reminder(on: .issue("i2"))?.remindAt == at("2026-12-09T09:00:00.000Z"))
    // Reschedule the existing one.
    ws.setReminder(on: .issue("i2"), at: at("2027-01-04T09:00:00.000Z"))
    #expect(ws.reminders.count == 1 && ws.reminder(on: .issue("i2"))?.remindAt == at("2027-01-04T09:00:00.000Z"))
    #expect(ws.store.outbox().last.map { ($0.kind, $0.id) } ?? ("", "") == ("update", "r1"))
    // A new one on a project.
    ws.setReminder(on: .project("p1"), at: at("2027-01-01T09:00:00.000Z"))
    let created = try #require(ws.store.outbox().last)
    #expect(created.kind == "create" && created.data["project_id"] == .string("p1") && created.data["remind_at"] == .string("2027-01-01T09:00:00.000Z"))
    #expect(ws.reminder(on: .project("p1"))?.userId == "u1")
    ws.cancelReminder(on: .issue("i2"))
    #expect(ws.reminder(on: .issue("i2")) == nil)
    #expect(ws.store.outbox().last?.kind == "delete")
    // A reminder's alert reads as a reminder.
    #expect(ws.alertText(ws.notifications["n5"]!).body == "Reminder: OPS-1")
}

/// INBOX-10: reminders on documents and initiatives schedule, reschedule and cancel like the
/// others, and their alerts name the page or initiative.
@MainActor
@Test func remindersOnDocumentsAndInitiatives() throws {
    let ws = try inboxFixture()
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Admin"]],
        "documents": [["id": "d1", "title": "Launch plan", "workspace": true, "location": "workspace"]],
        "initiatives": [["id": "in1", "name": "Ship 1.0", "status": "active"]],
        "reminders": [["id": "r9", "user_id": "u1", "document_id": "d1", "remind_at": "2026-12-09T09:00:00.000Z"]],
        "notifications": [
            ["id": "nd", "user_id": "u1", "kind": "reminder", "document_id": "d1", "created_at": "2026-12-09T09:00:00.000Z"],
            ["id": "ni", "user_id": "u1", "kind": "reminder", "initiative_id": "in1", "created_at": "2026-12-09T10:00:00.000Z"],
        ],
    ], seq: 11)
    #expect(ws.reminder(on: .document("d1"))?.id == "r9")
    #expect(ws.reminder(on: .initiative("in1")) == nil)
    ws.setReminder(on: .document("d1"), at: at("2027-01-04T09:00:00.000Z"))
    #expect(ws.store.outbox().last.map { ($0.kind, $0.id) } ?? ("", "") == ("update", "r9"))
    ws.setReminder(on: .initiative("in1"), at: at("2027-02-01T09:00:00.000Z"))
    let created = try #require(ws.store.outbox().last)
    #expect(created.kind == "create" && created.data["initiative_id"] == .string("in1"))
    #expect(ws.reminder(on: .initiative("in1"))?.initiativeId == "in1")
    ws.cancelReminder(on: .document("d1"))
    #expect(ws.reminder(on: .document("d1")) == nil)
    #expect(ws.alertText(ws.notifications["nd"]!).body == "Reminder: Launch plan")
    #expect(ws.alertText(ws.notifications["ni"]!).body == "Reminder: Ship 1.0")
}
