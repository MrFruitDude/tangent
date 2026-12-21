import Foundation
import Testing
@testable import TangentKit

// Pull request events and filters (AUTO-14, AUTO-15), customer, document and team triggers
// (AUTO-46, AUTO-47), Slack triggers and the Slack connector with its admin gate (AUTO-19 to
// AUTO-22), as the editor reads and writes them.

@Test func pullRequestTriggersCarryEveryEventAndTheirFilters() throws {
    let json: JSON = ["type": "pull_request", "events": .array(["checks_failed", "comment_resolved", "team_reviewers_added"].map(JSON.string)),
                      "repos": .array([.string("acme/app")]), "labels": .array([]),
                      "filters": ["labels": .array([.string("QA")]), "authors": .array([]), "base_branches": .array([.string("main")])]]
    let t = AutomationTrigger(json)
    #expect(t.prFilters == ["labels": ["QA"], "base_branches": ["main"]])
    #expect(t.summary == "Pull request: Checks failed, Comment resolved, Team reviewers added · 2 filters")
    #expect(AutomationTrigger(t.json) == t)
    // Every event the server takes is in exactly one group of the menu.
    #expect(AutomationTrigger.prEventGroups.flatMap { $0 }.sorted() == AutomationTrigger.prEventKeys.sorted())
    #expect(!t.runsOnDemand)
}

@Test func customerDocumentAndTeamEventsTakeNoConditions() {
    #expect(AutomationTrigger.events(of: "customers") == ["created", "updated"])
    #expect(AutomationTrigger.events(of: "documents") == ["content_changed"])
    #expect(AutomationTrigger.events(of: "teams", team: nil) == ["created", "member_joined", "member_left", "issue_moved_in"])
    // A team automation never sees a team being created.
    #expect(AutomationTrigger.events(of: "teams", team: "eng") == ["member_joined", "member_left", "issue_moved_in"])
    #expect(AutomationTrigger.workspaceEntities.contains("customers"))
    let doc = AutomationTrigger(kind: .event, entity: "documents", event: "content_changed")
    #expect(doc.summary == "Document content changed")
    #expect(!doc.runsOnDemand)
    #expect(doc.targetKind == nil, "no item field: these triggers can't run on demand")
    #expect(AutomationTrigger(kind: .event, entity: "teams", event: "member_joined").summary == "Member joins the team")
    #expect(AutomationTrigger.unconditional == ["customers", "documents", "teams"])
}

@MainActor @Test func slackTriggersRoundTripAndNeedWorkspaceChannelsAndReactions() {
    var t = AutomationTrigger(["type": "slack", "event": "reaction_added", "workspace_id": "T0ACME",
                               "channels": .array([.string("C0SUPPORT")]), "channel_names": .array([.string("support")]), "reactions": .array([.string("eyes")])])
    #expect(t.kind == .slack)
    #expect(t.summary == "Slack: Reaction :eyes: in #support")
    #expect(t.json.object?["reactions"] == .array([.string("eyes")]))
    #expect(AutomationRules.publishProblem(name: "x", description: "", instructions: "y", trigger: t) == nil)
    t.reactions = []
    #expect(AutomationRules.publishProblem(name: "x", description: "", instructions: "y", trigger: t) == "Choose at least one reaction.")
    t.event = "message_posted"
    #expect(t.json.object?["reactions"] == nil)
    t.channels = []
    #expect(AutomationRules.publishProblem(name: "x", description: "", instructions: "y", trigger: t) == "Choose at least one channel.")
    // A Slack trigger saved with no event reads as message posted.
    #expect(AutomationTrigger(["type": "slack"]).event == "message_posted")
}

@Test func slackSettingsSayWhatBlocksSlackAutomations() throws {
    let data = Data(#"{"workspaces": [{"workspace_id": "T0ACME", "workspace_name": "Acme", "agent": true, "automations": false, "linked": true},{"workspace_id": "T0BETA", "agent": true, "automations": true, "linked": false}], "can_manage": true}"#.utf8)
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let s = try d.decode(AutomationSlackSettings.self, from: data)
    #expect(s.canManage)
    #expect(s.problem("T0ACME")?.contains("Allow automations") == true)
    #expect(s.problem("T0BETA") == "Connect your Slack account in T0BETA first.")
    #expect(s.problem("T0NONE") == "That Slack workspace isn't connected.")
    // The connector rides in the capabilities.
    var caps = AutomationCapabilities(["slack": "T0ACME"])
    #expect(caps.slack == "T0ACME")
    caps.slack = nil
    #expect(caps.json.object?["slack"] == .null)
}

// Wave 30 fix pass (defect 3): what the server fills in on save (channel names, the Slack
// connector a Slack trigger brings) isn't an unsaved change, and summaries name channels.
@Test func savedSlackTriggersDontLookChangedAndNameTheirChannels() {
    let draft = AutomationTrigger(kind: .slack, event: "message_posted", slackWorkspace: "T0ACME", channels: ["C0SUPPORT"])
    #expect(draft.summary(channelName: { $0 == "C0SUPPORT" ? "support" : nil }) == "Slack: Message posted in #support")
    let saved = AutomationTrigger(["type": "slack", "event": "message_posted", "workspace_id": "T0ACME",
                                   "channels": .array([.string("C0SUPPORT")]), "channel_names": .array([.string("support")])])
    #expect(draft != saved)
    #expect(draft.absorbing(saved) == saved)
    #expect(saved.summary == "Slack: Message posted in #support")
    // Another channel is a real change.
    var other = draft
    other.channels = ["C0ENG"]
    #expect(other.absorbing(saved) != saved)
    // The connector the server attached for the trigger's workspace.
    let caps = AutomationCapabilities()
    let savedCaps = AutomationCapabilities(slack: "T0ACME")
    #expect(caps.absorbing(savedCaps, trigger: draft) == savedCaps)
    #expect(caps.absorbing(savedCaps, trigger: AutomationTrigger(kind: .webhook)) != savedCaps)
}
