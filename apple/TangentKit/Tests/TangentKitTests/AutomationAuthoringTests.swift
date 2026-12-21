import Foundation
import Testing
@testable import TangentKit

/// Maya (member of ENG and OPS), Leo (guest), and automations of every kind, as the server syncs them.
@MainActor
private func authoringFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    let sched: JSON = ["type": "schedule", "schedule": ["frequency": "daily", "interval": 1, "start_date": "2026-12-08", "time": "09:00", "timezone": "UTC", "weekdays": []]]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true], ["id": "u2", "name": "Leo", "role": "guest", "active": true]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering"], ["id": "ops", "key": "OPS", "name": "Operations"]],
        "team_members": [["id": "m1", "team_id": "eng", "user_id": "u1", "role": "member"], ["id": "m2", "team_id": "ops", "user_id": "u1", "role": "member"]],
        "issues": [["id": "i1", "team_id": "eng", "title": "One", "number": 1, "state_id": "s1"], ["id": "i2", "team_id": "eng", "title": "Two", "number": 2, "state_id": "s1"],
                   ["id": "i3", "team_id": "ops", "title": "Three", "number": 1, "state_id": "s2"]],
        "automations": [
            ["id": "label", "name": "Label helper", "team_id": "eng", "enabled": true, "draft": false, "trigger": ["type": "event", "entity": "issues", "event": "updated"], "instructions": "x"],
            ["id": "digest", "name": "Digest", "team_id": .null, "enabled": true, "draft": false, "trigger": sched, "instructions": "x"],
            ["id": "comment", "name": "On comment", "team_id": "eng", "enabled": true, "draft": false, "trigger": ["type": "event", "entity": "issues", "event": "commented"], "instructions": "x"],
            ["id": "proj", "name": "Project watch", "team_id": "eng", "enabled": true, "draft": false, "trigger": ["type": "event", "entity": "projects", "event": "updated"], "instructions": "x"],
            ["id": "off", "name": "Off", "team_id": "eng", "enabled": false, "draft": false, "trigger": ["type": "triage", "conditions": []], "instructions": "x"],
            ["id": "hook", "name": "Hook", "team_id": .null, "enabled": true, "draft": false, "trigger": ["type": "webhook"], "instructions": "x"],
            ["id": "tri", "name": "Triage", "team_id": "eng", "enabled": true, "draft": false, "trigger": ["type": "triage", "conditions": []], "instructions": "x"],
            ["id": "ini", "name": "Initiatives", "team_id": .null, "enabled": true, "draft": false, "trigger": ["type": "event", "entity": "initiatives", "event": "updated"], "instructions": "x"],
        ],
    ], seq: 10)
    ws.meId = "u1"
    return ws
}

@Test @MainActor
func theCommandMenuOffersAutomationsThatCanRunOnTheSelection() throws {
    let ws = try authoringFixture()
    // Two ENG issues: the ENG issue automations (not comment, project or switched-off ones) and the workspace schedule.
    let names = AutomationAuthoringRules.runnableOnSelection(ws, issueIds: ["i1", "i2"], permissions: nil).map(\.name)
    #expect(names == ["Digest", "Label helper", "Triage"])
    // An OPS issue in the selection: ENG automations drop out.
    #expect(AutomationAuthoringRules.runnableOnSelection(ws, issueIds: ["i1", "i3"], permissions: nil).map(\.name) == ["Digest"])
    #expect(AutomationAuthoringRules.runnableOnSelection(ws, issueIds: [], permissions: nil).isEmpty)
    let label = try #require(ws.automation("label"))
    #expect(AutomationAuthoringRules.selectionTitle(label, count: 2) == "Run automation “Label helper” on 2 issues")
    // Guests never run automations.
    ws.meId = "u2"
    #expect(AutomationAuthoringRules.runnableOnSelection(ws, issueIds: ["i1"], permissions: nil).isEmpty)
}

@Test @MainActor
func templatesAndMovesFollowTheTriggersRules() throws {
    let ws = try authoringFixture()
    #expect(AutomationAuthoringRules.templateEligible(try #require(ws.automation("digest"))))
    #expect(!AutomationAuthoringRules.templateEligible(try #require(ws.automation("hook"))), "webhook automations can't be templates")
    let places = [AutomationPlace(teamId: nil, title: "Workspace"), AutomationPlace(teamId: "eng", title: "Engineering"), AutomationPlace(teamId: "ops", title: "Operations")]
    #expect(AutomationAuthoringRules.moveTargets(ws, automation: try #require(ws.automation("label")), places: places).map(\.title) == ["Workspace", "Operations"])
    #expect(AutomationAuthoringRules.moveTargets(ws, automation: try #require(ws.automation("tri")), places: places).map(\.title) == ["Operations"], "triage stays in teams")
    #expect(AutomationAuthoringRules.moveTargets(ws, automation: try #require(ws.automation("ini")), places: places).isEmpty, "initiative events stay in the workspace")
    // Template management follows the workspace permission (members by default).
    #expect(AutomationAuthoringRules.mayManageTemplates(ws, permissions: nil))
    ws.meId = "u2"
    #expect(!AutomationAuthoringRules.mayManageTemplates(ws, permissions: nil))
}

@Test
func templatesVersionsAndWebhooksDecodeTheServersShape() throws {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let body = """
    {"workspace": [{"id": "t1", "name": "Release notes", "icon": "📝", "description": "", "workflow": {"instructions": "Write notes", "trigger": {"type": "schedule"}, "description": null}, "created_by": "u1", "created_at": "x", "updated_at": "x"}],
     "builtin": [{"key": "weekly_recap", "name": "Weekly recap", "icon": "calendar", "description": "Sum up", "available": true, "unavailable_reason": null, "team_only": false,
                  "questions": [{"key": "day", "prompt": "Which day?", "choices": [{"value": "monday", "label": "Monday"}, {"value": "friday", "label": "Friday"}]}]},
                 {"key": "answer_questions", "name": "Question answerer", "icon": "message-circle", "description": "", "available": false, "unavailable_reason": "Needs chat", "team_only": false, "questions": []}],
     "can_manage": true}
    """
    let t = try d.decode(AutomationTemplates.self, from: Data(body.utf8))
    #expect(t.canManage && t.workspace.count == 1 && t.builtin.count == 2)
    #expect(t.workspace[0].subtitle == "Schedule", "no description: the trigger")
    #expect(t.builtin[0].defaultAnswers == ["day": "monday"])
    #expect(!t.builtin[1].available && t.builtin[1].unavailableReason == "Needs chat")
    let v = try #require(AutomationVersion(["number": 2, "name": "Digest", "description": "", "instructions": "Post it",
                                             "trigger": ["type": "webhook"], "access": ["write": false, "teams": ["eng"]], "published_by": "u1", "published_at": "2026-12-08T13:00:00.000Z"]))
    #expect(v.number == 2 && v.trigger.kind == .webhook && !v.write && v.accessTeams == ["eng"] && v.publishedAt != nil)
    let revoked = try d.decode(AutomationWebhook.self, from: Data(#"{"url": "http://x/api/automations/a/webhook", "secret": null, "revoked": true, "example": null}"#.utf8))
    #expect(revoked.revoked && revoked.secret.isEmpty)
    let live = try d.decode(AutomationWebhook.self, from: Data(#"{"url": "u", "secret": "whsec_abc", "example": "curl", "signing": "standard-webhooks"}"#.utf8))
    #expect(!live.revoked && live.secret == "whsec_abc")
}

@Test @MainActor
func aRestoredVersionMatchesTheAutomationItWasSavedFrom() throws {
    let ws = try authoringFixture()
    let a = try #require(ws.automation("digest"))
    let same = try #require(AutomationVersion(["number": 1, "name": "Digest", "description": "", "instructions": "x", "trigger": a.trigger.json, "access": ["write": true, "teams": .null]]))
    #expect(same.matches(a))
    let older = try #require(AutomationVersion(["number": 1, "name": "Digest", "description": "", "instructions": "older", "trigger": a.trigger.json, "access": ["write": true, "teams": .null]]))
    #expect(!older.matches(a))
}

@Test
func failedRunNotificationsSayWhichAutomationAndWhy() throws {
    let n = try #require(InboxNotification(row: ["id": "n", "user_id": "u", "kind": "automation_run_failed",
                                                 "data": ["automation_name": "Daily digest", "automation_id": "a1", "run_id": "r1", "error": "The prompt is too long."]]))
    #expect(n.kind == .automationRunFailed && n.kind.title == "Automation run failed")
    #expect(n.automationFailedSentence == "“Daily digest” failed: The prompt is too long.")
}
