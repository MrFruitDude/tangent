import Foundation
import Testing
@testable import TangentKit

/// Teams TNG (public, triage on), SEC (private, triage on) and OPS (triage off), templates of
/// each kind, the Private Asks channel and a Slack channel, and two Asks, as the server sends
/// them (server/src/asks.rs).
@MainActor
private func asksFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent"], ["id": "t2", "key": "SEC", "name": "Security", "private": true],
                  ["id": "t3", "key": "OPS", "name": "Ops", "triage_enabled": false]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"], ["id": "tm2", "team_id": "t2", "user_id": "u1"]],
        "workflow_states": [
            ["id": "s0", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s2", "team_id": "t2", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s3", "team_id": "t3", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "VPN is down", "state_id": "s0", "priority": 0, "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i2", "team_id": "t2", "number": 1, "title": "Payroll", "state_id": "s2", "priority": 0, "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
        ],
        "templates": [
            ["id": "w1", "name": "Everywhere", "kind": "standard", "sort_order": 1],
            ["id": "a1", "name": "Bug", "team_id": "t1", "kind": "form", "sort_order": 2,
             "form": [["id": "steps", "label": "Steps", "type": "textarea", "required": true], ["id": "shot", "label": "Screenshot", "type": "upload"]]],
            ["id": "a2", "name": "Question", "team_id": "t1", "kind": "standard", "sort_order": 3],
            ["id": "b1", "name": "Access", "team_id": "t2", "kind": "standard", "sort_order": 4],
        ],
        "asks_settings": [["id": "asks", "enabled": true, "level": "advanced", "web_forms": true, "slack_advanced": false]],
        "intake_channels": [
            ["id": "c1", "name": "#help", "kind": "slack", "teams": [["team_id": "t1", "template_ids": ["a1", "a2"]]], "default_template_id": "a1", "allow_no_template": true, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "private-asks", "name": "Private Asks", "kind": "private", "teams": [], "allow_no_template": true, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
        "asks": [
            ["id": "k1", "team_id": "t1", "issue_id": "i1", "channel_id": "c1", "source": "slack", "requester_name": "Sam Outside", "requester_email": "sam@outside.test", "private": false, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "k2", "team_id": "t2", "issue_id": "i2", "channel_id": "private-asks", "source": "private", "requester_external_id": "U77", "private": true, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func asksDecodeSettingsChannelsAndRequests() throws {
    let ws = try asksFixture()
    let s = try #require(ws.asksSettings)
    #expect(s.enabled && s.isAdvanced && s.allowsWebForms && !s.allowsSlackAdvanced)
    // Private Asks first.
    #expect(ws.intakeChannels.map(\.id) == ["private-asks", "c1"])
    let help = try #require(ws.intakeChannel("c1"))
    #expect(help.kind == .slack && help.team("t1")?.templateIds == ["a1", "a2"] && help.defaultTemplateId == "a1")
    #expect(ws.ask(forIssue: "i1")?.requesterLabel == "Sam Outside")
    #expect(ws.ask(forIssue: "i2")?.isPrivate == true)
    #expect(ws.ask(forIssue: "i2")?.requesterLabel == "U77")
    #expect(AsksRules.summary(help, in: ws) == "Tangent · 2 templates")
}

@MainActor @Test func onlyTeamTemplatesQualifyAndPrivateAsksTakePrivateTeams() throws {
    let ws = try asksFixture()
    #expect(AsksRules.eligibleTemplates(team: "t1", in: Array(ws.templates.values)).map(\.id) == ["a1", "a2"])
    let privateAsks = try #require(ws.intakeChannel(IntakeChannel.privateId))
    #expect(AsksRules.connectableTeams(privateAsks, in: ws).map(\.id) == ["t2"])
    let help = try #require(ws.intakeChannel("c1"))
    #expect(AsksRules.connectableTeams(help, in: ws).map(\.id).sorted() == ["t2", "t3"], "TNG is connected already; OPS has no triage, which is allowed since wave 17")
    #expect(AsksRules.connectProblem(privateAsks, team: try #require(ws.teams["t1"]), in: ws) == "Private Asks file into private teams only.")
    #expect(AsksRules.connectProblem(help, team: try #require(ws.teams["t3"]), in: ws) == nil)
}

@MainActor @Test func turningOffTheDefaultTemplateClearsTheDefault() throws {
    let ws = try asksFixture()
    let help = try #require(ws.intakeChannel("c1"))
    let off = AsksRules.toggling(help, team: "t1", template: "a1")
    #expect(off.teams.first?.templateIds == ["a2"] && off.clearDefault)
    let other = AsksRules.toggling(help, team: "t1", template: "a2")
    #expect(other.teams.first?.templateIds == ["a1"] && !other.clearDefault)
    let on = AsksRules.toggling(help, team: "t1", template: "a3")
    #expect(on.teams.first?.templateIds == ["a1", "a2", "a3"])

    // The edit the settings page sends.
    ws.toggleAskTemplate("a1", team: "t1", in: "c1")
    #expect(ws.intakeChannel("c1")?.team("t1")?.templateIds == ["a2"])
    #expect(ws.intakeChannel("c1")?.defaultTemplateId == nil)
    ws.connectTeam("t2", to: "private-asks")
    #expect(ws.intakeChannel("private-asks")?.teams.map(\.teamId) == ["t2"])
}

@MainActor @Test func uploadInputsAreFilesNotFields() throws {
    let ws = try asksFixture()
    #expect(FormInput.Kind.upload.title == "File upload" && !FormInput.Kind.upload.canFillField && FormInput.Kind.text.canFillField)
    let bug = try #require(ws.templates["a1"])
    #expect(bug.form.map(\.kind) == [.textarea, .upload])
    // The composer asks only for what it can take; the upload never blocks it.
    var f = IssueFields(teamId: "t1")
    f.formValues = ["steps": ["Open it"]]
    let r = ws.composeForm(bug, f)
    #expect(r.missing.isEmpty)
    #expect(r.fields.description == "**Steps**\nOpen it")
}

@MainActor @Test func aCustomerInputDecodesAndReadsAsASectionInTheComposer() throws {
    let input = try #require(FormInput(json: .object(["id": "c", "label": "Company", "type": "text", "maps_to": "customer"])))
    #expect(input.mapsTo == .customer)
    #expect(input.json.object?["maps_to"]?.string == "customer")
    let ws = try asksFixture()
    let t = try #require(IssueTemplate(row: ["id": "x", "name": "CS", "team_id": "t1", "kind": "form", "form": [input.json]]))
    var f = IssueFields(teamId: "t1")
    f.formValues = ["c": ["Acme"]]
    #expect(ws.composeForm(t, f).fields.description == "**Company**\nAcme")
}
