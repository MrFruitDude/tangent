import Foundation
import Testing
@testable import TangentKit

/// The triage queue in the kit: views leave triage out by default (TRI-16, VIEW-55), the Triage
/// page hides snoozed issues unless asked (TRI-06, TRI-07), and the actions write what the
/// server expects (TRI-03, TRI-04, TRI-05, TRI-15).
@MainActor
private func triageFixture(requirePriority: Bool = false) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let later = Dates.fractional.string(from: Date().addingTimeInterval(3600))
    let past = Dates.fractional.string(from: Date().addingTimeInterval(-3600))
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [
            ["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 5, "triage_enabled": true, "triage_require_priority": .bool(requirePriority)],
            ["id": "t2", "key": "OPS", "name": "Ops", "issue_seq": 0, "triage_enabled": false],
        ],
        "team_members": [["id": "m1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [
            ["id": "tri", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "can", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 3],
            ["id": "dup", "team_id": "t1", "name": "Duplicate", "type": "canceled", "position": 4, "locked": true],
            ["id": "ops-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 0],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Crash on launch", "state_id": "tri", "priority": 0],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Snoozed report", "state_id": "tri", "snoozed_until": .string(later), "snoozed_by": "u1"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Woke up", "state_id": "tri", "snoozed_until": .string(past)],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Planned work", "state_id": "todo"],
            ["id": "i5", "team_id": "t1", "number": 5, "title": "Canonical", "state_id": "todo"],
        ],
        "attachments": [["id": "a1", "issue_id": "i1", "kind": "link", "url": "https://support.test/1", "title": "Ticket"]],
    ], seq: 1)
    return ws
}

@MainActor private func ids(_ sections: [IssueSection]) -> Set<String> { Set(sections.flatMap(\.issues).map(\.id)) }

@MainActor @Test func viewsLeaveTriageOutByDefault() throws {
    let ws = try triageFixture()
    // A team's issue list and a saved view without a status filter: no triage issues.
    #expect(ids(ws.sections(IssueFilter(teamId: "t1"))) == ["i4", "i5"])
    #expect(ids(ws.sections(IssueFilter())) == ["i4", "i5"])
    // A status filter naming triage (by type, id or name) brings them back.
    for cond in [FilterCondition(.statusType, .in, ["triage"]), FilterCondition(.status, .in, ["tri"]), FilterCondition(.status, .in, ["Triage"])] {
        let view = ViewFilter(conditions: [cond])
        #expect(view.namesTriage(in: ws))
        #expect(ids(ws.sections(IssueFilter(), view: view)) == ["i1", "i2", "i3"])
    }
    // Inside a nested group too.
    #expect(ViewFilter(match: .any, groups: [ViewFilter(conditions: [FilterCondition(.statusType, .in, ["triage", "unstarted"])])]).namesTriage(in: ws))
    // Excluding triage is not naming it.
    #expect(!ViewFilter(conditions: [FilterCondition(.statusType, .notIn, ["triage"])]).namesTriage(in: ws))
    // The display option shows them (VIEW-55), and survives a JSON round trip.
    var display = DisplayOptions()
    display.showTriage = true
    #expect(ids(ws.sections(IssueFilter(teamId: "t1"), display: display)) == ["i1", "i2", "i3", "i4", "i5"])
    let back = ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(display))
    #expect(back?.showTriage == true)
    #expect(!ViewJSON.encode(DisplayOptions()).contains("showTriage"), "written only when on")
    // My issues and search keep them.
    var mine = IssueFilter()
    mine.includesTriage = true
    #expect(ids(ws.sections(mine)).contains("i1"))
}

@MainActor @Test func triagePageHidesSnoozedUnlessShown() throws {
    let ws = try triageFixture()
    let page = IssueFilter(teamId: "t1", scope: .triage)
    // i2 is snoozed for another hour; i3's snooze has passed.
    #expect(ws.isSnoozed(ws.issues["i2"]!))
    #expect(!ws.isSnoozed(ws.issues["i3"]!))
    #expect(ids(ws.sections(page)) == ["i1", "i3"])
    var display = DisplayOptions()
    display.showSnoozed = true
    #expect(ids(ws.sections(page, display: display)) == ["i1", "i2", "i3"])
    #expect(ViewJSON.decode(DisplayOptions.self, ViewJSON.encode(display))?.showSnoozed == true)
}

@MainActor @Test func triageActionsWriteWhatTheServerExpects() throws {
    let ws = try triageFixture()
    #expect(ws.triageEnabled("t1"))
    #expect(!ws.triageEnabled("t2"))
    // Accept: the team's default status, with the comment in the same batch.
    #expect(ws.acceptState(team: "t1")?.id == "todo")
    #expect(ws.acceptTriage(["i1"], comment: "Reproduced."))
    let out = ws.store.outbox()
    #expect(out.suffix(2).map(\.entity) == ["issues", "comments"])
    #expect(out.suffix(2).first?.data == ["state_id": .string("todo")])
    #expect(ws.issues["i1"]?.stateId == "todo")
    // Decline: the first canceled status that is not Duplicate; no comment, no comment row.
    #expect(ws.declineState(team: "t1")?.id == "can")
    ws.declineTriage(["i3"])
    #expect(ws.store.outbox().last?.data == ["state_id": .string("can")])
    // Snooze: only the time is sent; the server stamps who.
    let until = Date().addingTimeInterval(7200)
    ws.snooze(["i2", "i4"], until: until)
    #expect(ws.store.outbox().last?.entity == "issues" && ws.store.outbox().last?.id == "i2", "i4 is not in triage")
    #expect(ws.store.outbox().last?.data.keys.sorted() == ["snoozed_until"])
    #expect(ws.issues["i2"]?.snoozedBy == "u1")
    ws.unsnooze(["i2"])
    #expect(ws.store.outbox().last?.data == ["snoozed_until": .null])
}

@MainActor @Test func mergeAndThePriorityRequirement() throws {
    let ws = try triageFixture(requirePriority: true)
    #expect(ws.acceptBlocker(["i1"]) == "Set a priority before accepting TNG-1.")
    #expect(!ws.acceptTriage(["i1"]))
    ws.setPriority(["i1"], .high)
    #expect(ws.acceptBlocker(["i1"]) == nil)
    // Merge: one command; locally the copy shows as Duplicate and its attachment moves.
    #expect(!ws.mergeDuplicate("i1", into: "i1"))
    #expect(ws.mergeDuplicate("i1", into: "i5"))
    #expect(ws.store.outbox().last?.data == ["merge_into": .string("i5")])
    #expect(ws.issues["i1"]?.stateId == "dup")
    #expect(ws.attachments["a1"]?.issueId == "i5")
    #expect(!ws.mergeCandidates(excluding: ["i1"]).contains { $0.id == "i1" })
}

@MainActor @Test func newIssuesStartInTriageFromTheTriageViewOrOutsideTheTeam() throws {
    let ws = try triageFixture()
    #expect(ws.newIssueStartState(team: "t1", inTriageView: true)?.id == "tri")
    #expect(ws.newIssueStartState(team: "t1", inTriageView: false)?.id == "todo", "a member's issue starts in the default status")
    // Not a member of Ops, but Ops has triage off.
    #expect(ws.newIssueStartState(team: "t2", inTriageView: false)?.id == "ops-todo")
    ws.meId = "someone-else"
    #expect(ws.newIssueStartState(team: "t1", inTriageView: false)?.id == "tri")
    // Toggling sends the setting.
    ws.meId = "u1"
    ws.setTriageEnabled(team: "t1", false)
    #expect(ws.store.outbox().last?.data == ["triage_enabled": .bool(false)])
    ws.setTriageRequiresPriority(team: "t1", true)
    #expect(ws.store.outbox().last?.data == ["triage_require_priority": .bool(true)])
}
