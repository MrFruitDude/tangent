import Foundation
import Testing
@testable import TangentKit

// AI-51 to AI-56, AUTO-23 to AUTO-25: what the connector settings read from
// `GET /api/agent/connectors` (server/src/agent/connectors.rs `list`), the automation's
// `capabilities.connectors`, and run steps that wait for approval.

private let served = """
{"policy": {"enabled": true, "mode": "directory"}, "can_admin": false, "redirect_uri": "https://t.example/api/agent/connectors/callback",
 "connectors": [
  {"id": "k1", "name": "Mixpanel", "url": "https://mcp.mixpanel.com/mcp", "description": "Product analytics", "auth": "oauth", "client_id": null,
   "has_client_secret": false, "scope": "workspace", "team": null, "owner_id": "u-admin", "owner_name": "Ada", "catalog_key": "mixpanel", "allowed": true, "can_edit": false,
   "account": {"status": "connected", "server_name": "Mixpanel", "last_error": null, "connected_at": "2026-12-10T10:00:00.000Z",
               "tools": [{"name": "Run-Funnels-Query", "title": null, "description": "Funnels", "read_only": true},
                         {"name": "Create-Cohort", "title": "Create cohort", "description": "Cohorts", "read_only": false}]}},
  {"id": "k2", "name": "Paper", "url": "https://paper.example/mcp", "description": "", "auth": "oauth", "scope": "personal", "team": null,
   "owner_id": "u-me", "allowed": false, "can_edit": true, "account": null},
  {"id": "k3", "name": "Team analytics", "url": "https://a.example/mcp", "description": "", "auth": "headers", "scope": "team",
   "team": {"id": "t1", "key": "TNG", "name": "Tangent"}, "owner_id": "u-x", "allowed": true, "can_edit": true, "account": {"status": "expired", "tools": []}},
  {"id": "k4", "name": "Other team", "url": "https://b.example/mcp", "description": "", "auth": "oauth", "scope": "team",
   "team": {"id": "t9", "key": "OPS", "name": "Ops"}, "owner_id": "u-x", "allowed": true, "can_edit": false, "account": null}],
 "catalog": [{"key": "segwise", "name": "Segwise", "url": "https://mcp.segwise.ai/mcp", "description": "Ad creative analytics", "allowed": false},
             {"key": "mixpanel", "name": "Mixpanel", "url": "https://mcp.mixpanel.com/mcp", "description": "Product analytics", "allowed": true}],
 "teams": [{"id": "t1", "can_manage": true}]}
"""

@Test func connectorStateDecodesAndListsWhatICanConnect() throws {
    let s = try ConnectorsAPI.decodeState(Data(served.utf8))
    #expect(s.policy.enabled && s.policy.directoryOnly && !s.canAdmin)
    #expect(ConnectorRules.directory(s).map(\.name) == ["Mixpanel"])
    // Mine: connected first, then by name; another team's shared connector (admins see those) is not mine.
    #expect(ConnectorRules.mine(s, me: "u-me").map(\.name) == ["Mixpanel", "Team analytics", "Paper"])
    #expect(ConnectorRules.team(s, "t1").map(\.id) == ["k3"])
    #expect(ConnectorRules.mayShare(s, team: "t1") && !ConnectorRules.mayShare(s, team: "t9"))
    let mixpanel = s.connectors[0]
    #expect(mixpanel.account?.tools.map(\.displayName) == ["Run-Funnels-Query", "Create cohort"])
    #expect(mixpanel.account?.tools.first?.readOnly == true)
    #expect(ConnectorRules.status(mixpanel, policy: s.policy) == "Connected · 2 tools")
    #expect(ConnectorRules.status(s.connectors[1], policy: s.policy) == "Not in the connector directory")
    #expect(ConnectorRules.status(s.connectors[2], policy: s.policy) == "Sign in again")
    #expect(ConnectorRules.status(s.connectors[3], policy: s.policy) == "Not connected")
    #expect(ConnectorRules.status(mixpanel, policy: .init(enabled: false)) == "Connectors are off")
    #expect(ConnectorRules.whose(s.connectors[2]) == "Shared with Tangent")
    #expect(ConnectorRules.authTitle("headers") == "Authentication headers")
    #expect(ConnectorRules.search(s.catalog, "creative").map(\.key) == ["segwise"])
}

@Test func connectorToolListShowsFiveUntilShowAll() {
    let tools = (1...8).map { ConnectorTool(name: "t\($0)") }
    #expect(ConnectorRules.shown(tools, all: false).count == 5)
    #expect(ConnectorRules.shown(tools, all: true).count == 8)
}

@Test func connectorHeadersAreReadOnePerLine() {
    #expect(ConnectorRules.headers("Authorization: Bearer abc:def\n\nX-Api-Key:  k1 \nbroken") == ["Authorization": "Bearer abc:def", "X-Api-Key": "k1"])
}

@Test func automationConnectorsChooseToolsAndApprovals() {
    var c = AutomationCapabilities(JSON.object(["connectors": [["id": "k1", "tools": nil, "auto_approve": false, "approved_tools": []]]]))
    #expect(c.connectors == [AutomationConnector(id: "k1")])
    var k = c.connectors[0]
    let all = ["a", "b", "c"]
    #expect(k.uses("b") && !k.alwaysApproved("b"))
    #expect(k.summary(toolCount: 3) == "All 3 tools · calls need approval")
    // Manage tools…: turning one off keeps the rest; turning it back on returns to "all".
    k.setUses("b", false, all: all)
    #expect(k.tools == ["a", "c"] && !k.uses("b"))
    k.setAlwaysApproved("a", true)
    #expect(k.alwaysApproved("a") && !k.alwaysApproved("c"))
    #expect(k.summary(toolCount: 3) == "2 of 3 tools · 1 always approved")
    k.setUses("b", true, all: all)
    #expect(k.tools == nil)
    // Turning a tool off drops its approval.
    k.setUses("a", false, all: all)
    #expect(k.approvedTools.isEmpty)
    k.autoApprove = true
    #expect(k.alwaysApproved("c") && k.summary(toolCount: 3) == "2 of 3 tools · every call approved automatically")
    c.connectors = [k]
    // The capabilities the editor sends carry the connectors.
    let sent = c.json.object?["connectors"]?.array?.first?.object
    #expect(sent?["id"] == "k1" && sent?["auto_approve"] == true && sent?["tools"] == .array(["b", "c"]))
    #expect(AutomationCapabilities(c.json) == c)
}

@Test func runStepsCarryConnectorApprovals() throws {
    let run = try #require(AutomationRun(row: [
        "id": "r1", "automation_id": "a1", "status": "needs_approval", "trigger_kind": "manual", "trigger": ["label": "Run now"],
        "actions": [
            ["tool": "analytics__query_funnel", "label": "Using Analytics · query_funnel", "state": "done", "detail": "step 3 31%", "connector": "Analytics"],
            ["tool": "analytics__create_cohort", "label": "Using Analytics · create_cohort", "state": "waiting", "detail": "Waiting for Mia's approval",
             "connector": "Analytics", "args": ["name": "Dropped", "size": 3], "approval": ["id": "ap1", "status": "pending"]],
            ["tool": "analytics__create_cohort", "label": "Using Analytics · create_cohort", "state": "denied", "detail": "Denied", "approval": ["id": "ap0", "status": "denied"]],
        ],
        "summary": [:],
    ]))
    #expect(run.statusTitle == "Needs approval" && run.finished)
    #expect(run.cancellable, "a run waiting for approvals can be cancelled")
    #expect(run.steps[0].connector == "Analytics" && run.steps[0].approvalId == nil)
    #expect(run.steps[1].waitingForApproval && run.steps[1].approvalId == "ap1" && !run.steps[1].failed)
    #expect(run.steps[1].args == "name: Dropped, size: 3")
    #expect(run.steps[2].failed && !run.steps[2].waitingForApproval)
}

// Wave 23 fixes.

@Test func signInOpensOnlyWebPages() {
    #expect(ConnectorRules.signInURL("https://tangent.example/api/agent/connectors/begin?ticket=t") != nil)
    #expect(ConnectorRules.signInURL("http://127.0.0.1:7945/api/agent/connectors/begin?ticket=t") != nil)
    #expect(ConnectorRules.signInURL("file:///System/Applications/Calculator.app?x=1") == nil)
    #expect(ConnectorRules.signInURL("javascript:alert(1)") == nil)
    #expect(ConnectorRules.signInURL("x-apple-calculator://open") == nil)
    #expect(ConnectorRules.signInURL("https://") == nil)
}

@Test func runsWaitingOrPausedCanBeCancelled() throws {
    for (status, can) in [("queued", true), ("running", true), ("blocked", true), ("needs_approval", true), ("succeeded", false), ("failed", false), ("cancelled", false)] {
        let run = try #require(AutomationRun(row: ["id": "r", "automation_id": "a", "status": .string(status), "trigger_kind": "manual"]))
        #expect(run.cancellable == can, "\(status)")
    }
}

@Test func aStepNotRunBecauseTheRunWasCancelledIsNotDone() throws {
    let run = try #require(AutomationRun(row: ["id": "r", "automation_id": "a", "status": "cancelled", "trigger_kind": "manual",
        "actions": [["tool": "analytics__create_cohort", "label": "Using Analytics · create_cohort", "state": "cancelled", "detail": "Not run: the run was cancelled", "approval": ["id": "ap", "status": "expired"]]]]))
    #expect(run.steps[0].failed && !run.steps[0].waitingForApproval)
}
