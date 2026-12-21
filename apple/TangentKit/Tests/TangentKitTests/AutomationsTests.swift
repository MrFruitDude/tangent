import Foundation
import Testing
@testable import TangentKit

/// Maya (member of ENG, owner of APP), Leo (guest), two teams, and automations and runs as the
/// server syncs them.
@MainActor
private func automationsFixture(role: String = "member") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role), "active": true], ["id": "u2", "name": "Leo", "role": "guest", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering", "automation_management": "members"],
                  ["id": "app", "key": "APP", "name": "Apps", "automation_management": "owners"],
                  ["id": "ops", "key": "OPS", "name": "Operations", "automation_management": "owners"]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "u1", "role": "member"], ["id": "m2", "team_id": "app", "user_id": "u1", "role": "owner"],
                         ["id": "m3", "team_id": "ops", "user_id": "u1", "role": "member"]],
        "automations": [
            ["id": "a1", "name": "Daily digest", "team_id": .null, "enabled": true, "draft": false, "created_at": "2026-12-08T10:00:00.000Z",
             "trigger": ["type": "schedule", "schedule": ["frequency": "weekly", "interval": 1, "start_date": "2026-12-08", "time": "09:00", "timezone": "UTC", "weekdays": [3, 1]]],
             "instructions": "Post a digest", "access": ["write": false, "teams": .null], "next_run_at": "2026-12-09T09:00:00.000Z", "run_count": 3],
            ["id": "a2", "name": "Bug triage", "team_id": "eng", "enabled": false, "draft": false, "created_at": "2026-12-08T11:00:00.000Z",
             "trigger": ["type": "event", "entity": "issues", "event": "matches", "conditions": [["field": "label", "op": "includes", "value": ["bug"]], ["field": "priority", "op": "is", "value": 1]]],
             "instructions": "Triage it"],
            ["id": "a3", "name": "Draft", "team_id": "eng", "enabled": false, "draft": true, "created_at": "2026-12-08T12:00:00.000Z", "trigger": [:]],
            ["id": "a4", "name": "Gone", "team_id": .null, "enabled": true, "draft": false, "deleted_at": "2026-12-08T13:00:00.000Z", "created_at": "2026-12-08T09:00:00.000Z",
             "trigger": ["type": "webhook"]],
            ["id": "a5", "name": "Paused", "team_id": .null, "enabled": true, "draft": false, "paused_reason": "spend_limit", "created_at": "2026-12-08T08:00:00.000Z",
             "trigger": ["type": "pull_request", "events": ["label_added", "merged"], "repos": ["acme/app"], "labels": ["QA"]]],
        ],
        "automation_runs": [
            ["id": "r1", "automation_id": "a1", "trigger_kind": "schedule", "trigger": ["kind": "schedule", "label": "Scheduled run"], "status": "succeeded",
             "dry_run": false, "created_at": "2026-12-08T09:00:00.000Z",
             "actions": [["tool": "create_issue", "label": "Creating issue “Flaky test”", "state": "done", "detail": "ENG-4 Flaky test", "dry": false],
                         ["tool": "add_comment", "label": "Commenting on ENG-1", "state": "done", "detail": "Commented on ENG-1", "dry": false]],
             "summary": ["changed": [["action": "created", "kind": "issue", "label": "ENG-4 Flaky test", "dry": false]],
                         "posted": [["kind": "comment", "where": "ENG-1", "text": "Filed ENG-4", "dry": false]]],
             "outcome": "Filed ENG-4."],
            ["id": "r2", "automation_id": "a1", "trigger_kind": "manual", "trigger": ["kind": "manual", "label": "Dry run", "item": "ENG-1 Login"], "status": "succeeded",
             "dry_run": true, "created_at": "2026-12-08T10:00:00.000Z",
             "summary": ["changed": [["action": "updated", "kind": "issue", "label": "ENG-1 Login", "dry": true]], "posted": []]],
            ["id": "r3", "automation_id": "a2", "trigger_kind": "event", "status": "blocked", "created_at": "2026-12-08T11:00:00.000Z", "error": "Paused: limit"],
        ],
    ], seq: 10)
    ws.meId = "u1"
    return ws
}

@MainActor
@Test func automationRowsDecodeAndListByTabAndPlace() throws {
    let ws = try automationsFixture()
    #expect(AutomationRules.list(ws, team: nil, tab: .active).map(\.id) == ["a2", "a1", "a5"])
    #expect(AutomationRules.list(ws, team: "eng", tab: .active).map(\.id) == ["a2"])
    #expect(AutomationRules.list(ws, team: nil, tab: .drafts).map(\.id) == ["a3"])
    #expect(AutomationRules.list(ws, team: nil, tab: .deleted).map(\.id) == ["a4"])
    let a1 = try #require(ws.automation("a1"))
    #expect(a1.status == "On" && !a1.write && a1.runCount == 3)
    #expect(a1.trigger.summary == "Every Monday and Wednesday at 09:00")
    #expect(ws.automation("a2")?.status == "Off")
    #expect(ws.automation("a2")?.trigger.summary == "Issue starts matching · 2 conditions")
    #expect(ws.automation("a3")?.status == "Draft")
    #expect(ws.automation("a3")?.trigger.summary == "No trigger yet")
    #expect(ws.automation("a4")?.status == "Deleted")
    #expect(ws.automation("a5")?.status == "Paused")
    #expect(ws.automation("a5")?.trigger.summary == "Pull request: Label added, Status: merged")
    #expect(AutomationRules.placeTitle(ws, try #require(ws.automation("a2"))) == "Engineering")
}

@MainActor
@Test func triggersRoundTripToTheServerShape() throws {
    let ws = try automationsFixture()
    let t = try #require(ws.automation("a2")).trigger
    #expect(t.conditions == [AutomationCondition(field: "label", op: "includes", values: ["bug"]), AutomationCondition(field: "priority", op: "is", values: ["1"])])
    #expect(t.json == ["type": "event", "entity": "issues", "event": "matches",
                       "conditions": [["field": "label", "op": "includes", "value": ["bug"]], ["field": "priority", "op": "is", "value": 1]]])
    let s = try #require(ws.automation("a1")).trigger
    #expect(s.json.object?["schedule"]?.object?["weekdays"] == [1, 3])
    #expect(AutomationTrigger(kind: .webhook).json == ["type": "webhook"])
    #expect(AutomationTrigger().json == [:])
    // Run now: schedules and item triggers, not comment, webhook or pull request ones.
    #expect(s.runsOnDemand && t.runsOnDemand && t.targetKind == "issue")
    #expect(!AutomationTrigger(kind: .event, event: "commented").runsOnDemand)
    #expect(!AutomationTrigger(kind: .webhook).runsOnDemand)
    #expect(AutomationSchedule(frequency: "hourly", interval: 2, startDate: "2026-12-08", time: "08:30").summary == "Every 2 hours from 08:30")
    #expect(AutomationSchedule(frequency: "monthly", startDate: "2026-12-31", time: "07:00").summary == "Every month on day 31 at 07:00")
}

@MainActor
@Test func publishingNeedsANameTriggerAndInstructionsWithinLimits() {
    let schedule = AutomationTrigger(kind: .schedule, schedule: AutomationSchedule(frequency: "weekly", startDate: "2026-12-08", weekdays: []))
    #expect(AutomationRules.publishProblem(name: " ", description: "", instructions: "x", trigger: schedule) == "Give the automation a name.")
    #expect(AutomationRules.publishProblem(name: String(repeating: "n", count: 65), description: "", instructions: "x", trigger: schedule)?.contains("64") == true)
    #expect(AutomationRules.publishProblem(name: "n", description: String(repeating: "d", count: 256), instructions: "x", trigger: schedule)?.contains("255") == true)
    #expect(AutomationRules.publishProblem(name: "n", description: "", instructions: "x", trigger: AutomationTrigger()) == "Choose a trigger.")
    #expect(AutomationRules.publishProblem(name: "n", description: "", instructions: "x", trigger: schedule) == "Pick at least one weekday.")
    let nine = AutomationTrigger(kind: .triage, conditions: Array(repeating: AutomationCondition(field: "label", op: "includes", values: ["b"]), count: 9))
    #expect(AutomationRules.publishProblem(name: "n", description: "", instructions: "x", trigger: nine)?.contains("at most 8") == true)
    #expect(AutomationRules.publishProblem(name: "n", description: "", instructions: " ", trigger: AutomationTrigger(kind: .webhook)) == "Write instructions for the agent.")
    #expect(AutomationRules.publishProblem(name: "n", description: "", instructions: "Do it", trigger: AutomationTrigger(kind: .webhook)) == nil)
}

@MainActor
@Test func teamRulesDecideWhoManagesAutomationsAndWhereNewOnesGo() throws {
    let ws = try automationsFixture()
    // Members manage ENG's; APP and OPS are owners-only: Maya owns APP, not OPS.
    #expect(AutomationRules.mayManage(ws, team: "eng", permissions: nil))
    #expect(AutomationRules.mayManage(ws, team: "app", permissions: nil))
    #expect(!AutomationRules.mayManage(ws, team: "ops", permissions: nil))
    #expect(AutomationRules.mayManage(ws, team: nil, permissions: nil), "manage_automations defaults to members")
    let all = AutomationSettings(enabled: true)
    #expect(AutomationRules.places(ws, settings: all, permissions: nil).map(\.title) == ["Workspace", "Apps", "Engineering"])
    // Restricted to selected teams: no workspace automations.
    #expect(AutomationRules.places(ws, settings: AutomationSettings(enabled: true, teams: ["eng"]), permissions: nil).map(\.title) == ["Engineering"])
    #expect(AutomationRules.places(ws, settings: AutomationSettings(enabled: false), permissions: nil).isEmpty)
    ws.meId = "u2"
    #expect(!AutomationRules.mayManage(ws, team: "eng", permissions: nil), "guests never")
}

@MainActor
@Test func runsDecodeStepsSummariesAndStatus() throws {
    let ws = try automationsFixture()
    let runs = AutomationRules.runs(ws, of: "a1")
    #expect(runs.map(\.id) == ["r2", "r1"])
    let r1 = runs[1]
    #expect(r1.steps.map(\.label) == ["Creating issue “Flaky test”", "Commenting on ENG-1"])
    #expect(r1.changed.map(\.text) == ["Created issue ENG-4 Flaky test"])
    #expect(r1.posted.map(\.text) == ["ENG-1: Filed ENG-4"])
    #expect(r1.summaryLine == "1 change, 1 message")
    let r2 = runs[0]
    #expect(r2.dryRun && r2.item == "ENG-1 Login" && r2.triggerLabel == "Dry run")
    #expect(r2.changed.map(\.text) == ["Would have updated issue ENG-1 Login"])
    let r3 = try #require(AutomationRules.runs(ws, of: "a2").first)
    #expect(r3.statusTitle == "Paused" && r3.finished && !r3.hasDetails && r3.summaryLine == "")
}

@MainActor
@Test func editsGoOutAsAutomationMutations() throws {
    let ws = try automationsFixture()
    let id = ws.createAutomation(name: "Weekly recap", teamId: "eng", trigger: AutomationTrigger(kind: .webhook), instructions: "Recap")
    #expect(ws.automation(id)?.draft == true && ws.automation(id)?.ownerId == "u1")
    ws.setAutomationEnabled("a2", true)
    #expect(ws.automation("a2")?.enabled == true)
    ws.deleteAutomation("a2")
    #expect(ws.automation("a2")?.deletedAt != nil)
    #expect(AutomationRules.list(ws, team: "eng", tab: .deleted).map(\.id) == ["a2"])
    ws.restoreAutomation("a2")
    #expect(ws.automation("a2")?.deletedAt == nil)
    let pending = ws.store.outbox().filter { $0.entity == "automations" }
    #expect(pending.map(\.kind) == ["create", "update", "update", "update"])
    #expect(pending[0].data["team_id"] == "eng" && pending[0].data["draft"] == true)
    #expect(AutomationRules.teamRule(ws, team: "app") == "owners")
}
