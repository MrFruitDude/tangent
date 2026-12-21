import Foundation
import Testing
@testable import TangentKit

private let base = Date(timeIntervalSince1970: 1_796_810_400) // 2026-12-09 10:00 UTC

private func iso(_ d: Date) -> JSON { .string(Dates.fractional.string(from: d)) }

@MainActor
private func fixture(extraIssues: [Row] = [], rules: [Row] = [], shifts: [Row] = [], team: Row = [:]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    var t: Row = ["id": "t1", "key": "ENG", "name": "Engineering", "issue_seq": 0, "triage_owner_ids": ["u2", "u3", "u4"]]
    for (k, v) in team { t[k] = v }
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Maya", "role": "admin", "active": true],
            ["id": "u2", "name": "Jonas", "role": "member", "active": true],
            ["id": "u3", "name": "Priya", "role": "member", "active": true, "away_until": iso(base.addingTimeInterval(3_600))],
            ["id": "u4", "name": "Sam", "role": "member", "active": true],
            ["id": "u5", "name": "Leo", "role": "member", "active": false],
        ],
        "teams": [t, ["id": "t2", "key": "APP", "name": "Apps", "issue_seq": 0]],
        "team_members": [
            ["id": "m1", "team_id": "t1", "user_id": "u1"], ["id": "m2", "team_id": "t1", "user_id": "u2"],
            ["id": "m3", "team_id": "t1", "user_id": "u3"], ["id": "m4", "team_id": "t1", "user_id": "u4"],
            ["id": "m5", "team_id": "t1", "user_id": "u5"],
        ],
        "workflow_states": [
            ["id": "s-tri", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 2],
            ["id": "s2-todo", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "labels": [["id": "l-bug", "name": "Bug"]],
        "issues": extraIssues,
        "rules": rules,
        "triage_shifts": shifts,
    ], seq: 1)
    return ws
}

/// An issue with a 24-hour SLA that started at `base`.
private func slaIssue(_ id: String, state: String = "s-todo", priority: Int = 0, completedAt: Date? = nil) -> Row {
    var r: Row = ["id": .string(id), "team_id": "t1", "number": 1, "title": .string(id), "state_id": .string(state), "priority": .from(priority), "assignee_id": "u1",
                  "created_at": iso(base), "sla_started_at": iso(base), "sla_medium_risk_at": iso(base.addingTimeInterval(12 * 3_600)),
                  "sla_high_risk_at": iso(base.addingTimeInterval(18 * 3_600)), "sla_breaches_at": iso(base.addingTimeInterval(24 * 3_600)), "sla_rule_id": "r1"]
    if let completedAt { r["completed_at"] = iso(completedAt) }
    return r
}

@MainActor @Test func slaRiskBucketsFollowTheClock() throws {
    let ws = try fixture(extraIssues: [
        slaIssue("open"),
        slaIssue("made it", state: "s-done", completedAt: base.addingTimeInterval(20 * 3_600)),
        slaIssue("late", state: "s-done", completedAt: base.addingTimeInterval(30 * 3_600)),
        ["id": "plain", "team_id": "t1", "title": "plain", "state_id": "s-todo"],
    ])
    let open = try #require(ws.issues["open"])
    #expect(ws.slaStatus(open, now: base.addingTimeInterval(3_600)) == .lowRisk)
    #expect(ws.slaStatus(open, now: base.addingTimeInterval(13 * 3_600)) == .mediumRisk)
    #expect(ws.slaStatus(open, now: base.addingTimeInterval(19 * 3_600)) == .highRisk)
    #expect(ws.slaStatus(open, now: base.addingTimeInterval(25 * 3_600)) == .breached)
    #expect(ws.slaStatus(ws.issues["made it"]!, now: base.addingTimeInterval(99 * 3_600)) == .achieved)
    #expect(ws.slaStatus(ws.issues["late"]!, now: base) == .failed)
    #expect(ws.slaStatus(ws.issues["plain"]!) == nil)
    #expect(ws.slaShortText(open, now: base.addingTimeInterval(3_600)) == "23h")
    #expect(ws.slaShortText(open, now: base.addingTimeInterval(23 * 3_600 + 50 * 60)) == "10m")
    #expect(ws.slaShortText(open, now: base.addingTimeInterval(30 * 3_600)) == "Breached")
    // The icon warms as the deadline nears.
    #expect(SLAStatus.lowRisk.color != SLAStatus.highRisk.color)
}

@MainActor @Test func slaGroupingAndTheMyIssuesBucket() throws {
    // Created at base; the SLA timestamps are relative to "now" for the live grouping.
    let now = Date()
    func row(_ id: String, breachIn hours: Double, priority: Int = 0) -> Row {
        ["id": .string(id), "team_id": "t1", "title": .string(id), "state_id": "s-todo", "priority": .from(priority), "assignee_id": "u1",
         "sla_started_at": iso(now.addingTimeInterval(-3_600)), "sla_medium_risk_at": iso(now.addingTimeInterval(hours * 3_600 / 2 - 1_800)),
         "sla_high_risk_at": iso(now.addingTimeInterval(hours * 3_600 * 0.75 - 900)), "sla_breaches_at": iso(now.addingTimeInterval(hours * 3_600))]
    }
    let ws = try fixture(extraIssues: [
        row("soon", breachIn: 0.1), row("later", breachIn: 48), row("gone", breachIn: -2), row("urgent", breachIn: -1, priority: 1),
        ["id": "none", "team_id": "t1", "title": "none", "state_id": "s-todo", "assignee_id": "u1"],
    ])
    var d = DisplayOptions()
    d.grouping = .sla
    let sections = ws.sections(IssueFilter(), display: d)
    #expect(sections.map(\.title) == ["Breached", "High risk", "Low risk", "No SLA"])
    #expect(Set(sections[0].issues.map(\.id)) == ["gone", "urgent"])
    #expect(sections[1].issues.map(\.id) == ["soon"])
    #expect(sections.last?.value == .sla(nil))
    // Dropping into an SLA group changes nothing: the bucket follows from the deadline.
    #expect(ws.fields(moving: ws.issues["later"]!, to: .sla(.breached)) == nil)
    // My issues: urgent first, then SLAs breached or at high risk, before blocked and the rest.
    #expect(ws.focusBucket(ws.issues["urgent"]!) == .urgent)
    #expect(ws.focusBucket(ws.issues["gone"]!) == .sla)
    #expect(ws.focusBucket(ws.issues["soon"]!) == .sla)
    #expect(ws.focusBucket(ws.issues["later"]!) == .todo)
    #expect(FocusBucket.allCases.prefix(3) == [.urgent, .sla, .blocked])
    #expect(FocusBucket.sla.title == "SLA at risk")
}

@MainActor @Test func clashingTriageRulesAreFlagged() throws {
    func rule(_ id: String, team: String = "t1", pos: Double, actions: Row, enabled: Bool = true) -> Row {
        ["id": .string(id), "team_id": .string(team), "kind": "triage", "name": .string(id), "position": .number(pos), "enabled": .bool(enabled),
         "filters": ["match": "all", "conditions": []], "actions": .object(actions)]
    }
    let ws = try fixture(rules: [
        rule("first", pos: 1, actions: ["state_id": "s-todo", "label_ids": ["l-bug"]]),
        rule("second", pos: 2, actions: ["state_id": "s-done", "label_ids": ["l-bug"]]),
        rule("third", pos: 3, actions: ["priority": 2, "label_ids": ["l-other"]]),
        rule("off", pos: 4, actions: ["priority": 4], enabled: false),
        rule("to-apps", pos: 5, actions: ["team_id": "t2"]),
        rule("back", team: "t2", pos: 1, actions: ["team_id": "t1"]),
    ])
    #expect(ws.rules(team: "t1", kind: .triage).map(\.id) == ["first", "second", "third", "off", "to-apps"])
    let c = ws.triageRuleConflicts(team: "t1")
    #expect(c["first"] == nil)
    #expect(c["second"]?.contains("Clashes with “first”: both set the status") == true)
    #expect(c["third"] == nil, "adding different labels is not a clash")
    #expect(c["off"] == nil, "disabled rules don't clash")
    #expect(c["to-apps"]?.contains("Sends issues to Apps, whose rules send them back here") == true)
    #expect(ws.ruleActionsText(ws.rule("first")!) == "Set status to Todo · Add Bug")
}

@MainActor @Test func ruleWritesKeepTheirOrder() throws {
    let ws = try fixture()
    var f = ViewFilter()
    f.conditions = [FilterCondition(.label, .in, ["l-bug", "l-x", "l-y"])]
    let a = ws.createRule(team: "t1", kind: .triage, name: "Bugs", filter: f, actions: ["priority": 1])
    let b = ws.createRule(team: "t1", kind: .sla, name: "Fast", filter: ViewFilter(), actions: ["sla": SLADuration(3, .businessDays).json])
    let c = ws.createRule(team: "t1", kind: .triage, name: "Rest", filter: ViewFilter(), actions: ["assignee_id": "u2"])
    let sent = ws.store.outbox().first { $0.id == a }!
    #expect(sent.data["kind"] == "triage")
    #expect(sent.data["filters"]?.object?["conditions"]?.array?.first?.object?["values"] == ["l-bug", "l-x", "l-y"])
    #expect(ws.rule(b)?.slaDuration == SLADuration(3, .businessDays))
    #expect(ws.ruleActionsText(ws.rule(b)!) == "SLA of 3 business days")
    ws.moveRule(c, by: -1)
    #expect(ws.rules(team: "t1", kind: .triage).map(\.id) == [c, a])
    ws.updateRule(a, enabled: false)
    #expect(ws.rule(a)?.enabled == false)
    ws.deleteRule(c)
    #expect(ws.rules(team: "t1", kind: .triage).map(\.id) == [a])
}

@MainActor @Test func whoIsOnTriageDutyAndWhoIsNext() throws {
    // Priya is away for an hour after `base`; Leo is suspended.
    let ws = try fixture(team: ["triage_rotation_last": "u2"])
    #expect(ws.onTriageDuty("t1", now: base).map(\.name) == ["Jonas", "Sam"])
    #expect(ws.onTriageDuty("t1", now: base.addingTimeInterval(7_200)).map(\.name) == ["Jonas", "Priya", "Sam"])
    // Round robin: after Jonas comes Sam while Priya is away, Priya once she is back.
    #expect(ws.nextTriageAssignee("t1", now: base)?.name == "Sam")
    #expect(ws.nextTriageAssignee("t1", now: base.addingTimeInterval(7_200))?.name == "Priya")
    #expect(ws.triageDutyNotice("t1", now: base) == "Sam is on triage duty and will be assigned.")

    // A shift in the custom schedule wins over the list while it runs.
    let shifted = try fixture(shifts: [["id": "sh1", "team_id": "t1", "user_id": "u1", "starts_at": iso(base.addingTimeInterval(-60)), "ends_at": iso(base.addingTimeInterval(3_600))]])
    #expect(shifted.onTriageDuty("t1", now: base).map(\.name) == ["Maya"])
    #expect(shifted.onTriageDuty("t1", now: base.addingTimeInterval(4_000)).map(\.name) == ["Jonas", "Priya", "Sam"])
    #expect(shifted.triageShifts(team: "t1").count == 1)

    // Notify mode assigns nobody; the notice says who hears about it.
    let alerting = try fixture(team: ["triage_duty_mode": "alert"])
    #expect(alerting.nextTriageAssignee("t1", now: base) == nil)
    #expect(alerting.triageDutyNotice("t1", now: base) == "On triage duty: Jonas, Sam. They will be notified.")
    alerting.setTriageDutyMode(team: "t1", .assign)
    #expect(alerting.store.outbox().last?.data == ["triage_duty_mode": "assign"])
}

@MainActor @Test func manualSLAAndTeamSettingsWrite() throws {
    let ws = try fixture(extraIssues: [["id": "i1", "team_id": "t1", "title": "x", "state_id": "s-todo", "due_date": "2026-12-20"]])
    let deadline = base.addingTimeInterval(48 * 3_600)
    ws.setManualSLA("i1", breachesAt: deadline)
    #expect(ws.store.outbox().last?.data == ["sla_breaches_at": iso(deadline)])
    ws.setSLAEnabled(team: "t1", true)
    ws.setSLAWorkWeek(team: "t1", .sunThu)
    ws.setSLAStartsAtCreation(team: "t1", true)
    let t = try #require(ws.teams["t1"])
    #expect(t.slaEnabled && t.slaWorkWeek == .sunThu && t.slaStartAtCreation)
    ws.setAway(until: base)
    #expect(ws.store.outbox().last?.data == ["away_until": iso(base)])
}
