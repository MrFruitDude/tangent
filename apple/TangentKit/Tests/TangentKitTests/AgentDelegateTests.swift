import Foundation
import Testing
@testable import TangentKit

/// Sam, an installed agent "Coder", Sam's own agents Harbor (works in SYNC) and Ridge, Mia's Pike,
/// and one agent that never chose a name.
@MainActor private func workspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    let made = "2026-12-30T10:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Sam Ito", "active": true, "kind": "person"], ["id": "u2", "name": "Mia Ray", "active": true, "kind": "person"],
            ["id": "bot", "name": "Coder", "active": true, "kind": "system", "agent": .object(["client_id": "c", "mentionable": true, "assignable": true, "teams": .null])],
        ],
        "teams": [["id": "t1", "key": "SYNC", "name": "Sync", "color": "#30A46C"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "color": "#fff", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "One", "state_id": "s1", "assignee_id": "u1", "delegate_agent_id": "a1", "created_at": .string(made)],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Two", "state_id": "s1", "delegate_id": "bot", "created_at": .string(made)],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Three", "state_id": "s1", "delegate_agent_id": "gone", "created_at": .string(made)],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Four", "state_id": "s1", "created_at": .string(made)],
        ],
        "agent_identities": [
            ["id": "a1", "owner_id": "u1", "name": "Harbor", "color": "#7BC47F", "created_at": "2026-12-01T10:00:00.000Z"],
            ["id": "a2", "owner_id": "u1", "name": "Ridge", "created_at": "2026-12-02T10:00:00.000Z"],
            ["id": "a3", "owner_id": "u2", "name": "Pike", "created_at": "2026-12-03T10:00:00.000Z"],
            ["id": "a4", "owner_id": "u1", "name": "Sam's agent #1", "introduced": false, "created_at": "2026-12-04T10:00:00.000Z"],
        ],
        "agent_teams": [["id": "m1", "agent_id": "a1", "team_id": "t1", "created_at": .string(made)]],
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

@MainActor @Test func anIssueShowsItsAgentOfEitherKind() throws {
    let ws = try workspace()
    let name = { (id: String) in ws.issues[id].flatMap { ws.delegate(of: $0)?.signature } }
    #expect(name("i1") == "Harbor (Sam Ito's agent)" && name("i2") == "Coder (agent)")
    // One that is gone is nobody.
    #expect(name("i3") == nil && name("i4") == nil)
    #expect(ws.delegatedIssues("a1").map(\.id) == ["i1"])
}

@MainActor @Test func myOwnAgentsAreOfferedTheTeamsFirst() throws {
    let ws = try workspace()
    #expect(ws.ownAgentChoices(team: "t1").map(\.name) == ["Harbor", "Ridge"])
    #expect(ws.ownAgentChoices(team: nil).map(\.name) == ["Ridge", "Harbor"])
    // The one it has stays in the menu, also when it is someone else's.
    #expect(ws.ownAgentChoices(team: "t1", current: "a3", most: 1).map(\.name) == ["Pike", "Harbor"])
    #expect(ws.delegatesInUse.map(\.name) == ["Coder", "Harbor"])
}

@MainActor @Test func choosingOneKindReplacesTheOther() throws {
    let ws = try workspace()
    let sent = { ws.store.outbox().last { $0.entity == "issues" }?.data }
    ws.setDelegate(["i4"], to: "a2")
    #expect(ws.issues["i4"]?.delegateAgentId == "a2" && sent() == ["delegate_agent_id": "a2"])
    ws.setDelegate(["i2"], to: "a2")
    #expect(ws.issues["i2"]?.delegateId == nil && ws.issues["i2"]?.delegateAgentId == "a2")
    ws.setDelegate(["i1"], to: "bot")
    #expect(ws.issues["i1"]?.delegateId == "bot" && ws.issues["i1"]?.delegateAgentId == nil && ws.issues["i1"]?.assigneeId == "u1")
    // An older server hears of its own column only.
    ws.setDelegate(["i1"], to: nil)
    #expect(ws.issues["i1"]?.delegate == nil && sent() == ["delegate_id": .null])
    ws.setDelegate(["i4"], to: nil)
    #expect(ws.issues["i4"]?.delegate == nil && sent() == ["delegate_agent_id": .null])
}

@MainActor @Test func filtersAndHistoryKnowBothKinds() throws {
    let ws = try workspace()
    let matching = { (values: [String?]) in
        ws.issues.values.filter { FilterCondition.values(of: .delegate, $0, ws).contains { v in values.contains(v) } }.map(\.id).sorted()
    }
    #expect(matching(["a1", "bot"]) == ["i1", "i2"] && matching([nil]) == ["i4"])
    let entry = { (from: JSON?, to: JSON?, agent: String?) in
        ws.describe(HistoryEntry(kind: "changed", at: "2026-12-30T10:00:00.000Z", actorId: "u1", agentId: agent, field: "delegate_agent_id", from: from, to: to))
    }
    #expect(entry(nil, "a1", nil) == "delegated the issue to Harbor")
    #expect(entry(nil, "a1", "a1") == "took on the issue")
    #expect(entry("a1", "a2", "a1") == "changed the delegate from Harbor to Ridge")
    #expect(entry("a3", nil, nil) == "removed the delegate Pike")
}
