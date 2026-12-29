import Foundation
import Testing
@testable import TangentKit

/// Sam, two of Sam's agents (Harbor started Finch) and what each of them wrote.
@MainActor
private func fixture(identities: Bool = true) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let at = "2026-12-01T10:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Sam Ito", "role": "owner", "active": true, "color": "#112233"],
                  ["id": "bot", "name": "Review Bot", "kind": "system", "agent": ["owner_id": "u1", "teams": ["t1"]], "active": true]],
        "teams": [["id": "t1", "key": "ENG", "name": "Engineering"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "agent_identities": identities ? [
            ["id": "a1", "owner_id": "u1", "name": "Harbor", "about": "Checks releases", "color": "#0F783C", "avatar": ["eyes": "wink", "mouth": "laugh", "background": "#F1F4DC", "tilt": -8, "look": "up-right", "eye_spacing": "wide"], "model": "Claude Opus", "harness": "Claude Code",
             "introduced": true, "created_at": .string(at)],
            ["id": "a2", "owner_id": "u1", "name": "Finch", "avatar": ["eyes": "lasers", "tilt": 900], "parent_id": "a1", "introduced": true, "created_at": .string(at)],
        ] : [],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Ship it", "state_id": "s1", "creator_id": "u1", "agent_id": "a1", "created_at": .string(at)]],
        "comments": [
            ["id": "c1", "issue_id": "i1", "user_id": "u1", "agent_id": "a1", "body": "From Harbor", "created_at": .string(at)],
            ["id": "c2", "issue_id": "i1", "user_id": "u1", "body": "From Sam", "created_at": .string(at), "updated_at": "2026-12-01T11:00:00.000Z",
             "edited_by": ["agent_id": "a2"]],
            ["id": "c3", "issue_id": "i1", "user_id": "u1", "agent_id": "a2", "body": "From Finch", "created_at": .string(at), "updated_at": "2026-12-01T11:00:00.000Z",
             "edited_by": ["agent_id": .null]],
        ],
        "notifications": [
            ["id": "n1", "user_id": "u1", "actor_id": "u1", "agent_id": "a1", "kind": "mention", "issue_id": "i1", "comment_id": "c1", "created_at": .string(at)],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func agentsAreNamedApartFromTheirPerson() throws {
    let ws = try fixture()
    let sam = try #require(ws.author("u1")), harbor = try #require(ws.author("u1", agent: "a1"))
    #expect(sam.name == "Sam Ito" && !sam.isAgent && sam.signature == "Sam Ito")
    #expect(harbor.name == "Harbor" && harbor.isAgent && harbor.initials == "H" && harbor.color == "#0F783C")
    #expect(harbor.kindTitle == "Sam Ito's agent" && harbor.signature == "Harbor (Sam Ito's agent)")
    // An installed agent reads the same way.
    let bot = try #require(ws.author("bot"))
    #expect(bot.isAgent && bot.signature == "Review Bot (Sam Ito's agent)")
    #expect(ws.author(nil) == nil && ws.author("gone") == nil)
}

@MainActor @Test func anAgentWithoutAProfileHereNeverReadsAsItsPerson() throws {
    let ws = try fixture(identities: false)
    let a = try #require(ws.author("u1", agent: "a1"))
    #expect(a.name == "An agent" && a.isAgent)
    // Not even when its person is unknown on this device.
    #expect(ws.author("gone", agent: "a1")?.signature == "An agent (agent)")
}

@MainActor @Test func lineageNamesWhoStartedAnAgentAndEndsOnALoop() throws {
    let ws = try fixture()
    #expect(ws.lineage(of: "a2").map(\.name) == ["Harbor"])
    #expect(ws.lineage(of: "a1").isEmpty)
    ws.apply(ops: [Op(seq: 2, entity: "agent_identities", id: "a1", kind: "update", data: ["id": "a1", "owner_id": "u1", "name": "Harbor", "parent_id": "a2"])])
    #expect(ws.lineage(of: "a2").map(\.id) == ["a1"])
}

@MainActor @Test func anEditByAnotherHandSaysWhose() throws {
    let ws = try fixture()
    #expect(ws.editor(of: ws.comments["c1"]!) == nil)
    #expect(ws.editor(of: ws.comments["c2"]!)?.name == "Finch")
    #expect(ws.editor(of: ws.comments["c3"]!)?.name == "Sam Ito")
}

@MainActor @Test func theInboxListsAnAgentApartFromItsPerson() throws {
    let ws = try fixture()
    let n = try #require(ws.notifications["n1"])
    #expect(n.actorKey == "a1")
    #expect(ws.inboxActors().map(\.id) == ["a1"] && ws.inboxActors().first?.name == "Harbor")
    #expect(ws.inboxItems(actor: "u1").isEmpty && ws.inboxItems(actor: "a1").map(\.id) == ["n1"])
    #expect(ws.alertText(n).body.hasPrefix("Harbor (Sam Ito's agent) mentioned you"))
}

@MainActor @Test func anAgentAssigningItsPersonIsNotSelfAssignment() throws {
    let ws = try fixture()
    let entry = { (agent: String?) in HistoryEntry(kind: "changed", at: "2026-12-01T10:00:00.000Z", actorId: "u1", agentId: agent, field: "assignee_id", from: .null, to: .string("u1")) }
    #expect(ws.describe(entry(nil)) == "self-assigned the issue")
    #expect(ws.describe(entry("a1")) == "assigned to Sam Ito")
}

@Test func pageWritersKeepAPersonAndTheirAgentsApart() {
    let a = DocumentAuthorship(revision: 3, spans: [
        AuthorshipSpan(start: 0, length: 4, actorId: "u1"),
        AuthorshipSpan(start: 4, length: 10, actorId: "u1", agentId: "a1", actorKind: .agent),
        AuthorshipSpan(start: 14, length: 3, actorId: "u1"),
    ])
    #expect(a.writers.map(\.writer) == ["a1", "u1"] && a.writers.map(\.length) == [10, 7])
}

@MainActor @Test func anAgentsOwnLookIsKeptAndUnknownPartsAreDrawnPlainly() throws {
    let ws = try fixture()
    let harbor = try #require(ws.author("u1", agent: "a1")?.avatar)
    #expect(harbor.eyes == .wink && harbor.mouth == .laugh && harbor.background == "#F1F4DC" && harbor.tilt == -8)
    #expect(harbor.spacing == 3 && harbor.lookX == 1 && harbor.lookY == -1)
    let finch = try #require(ws.author("u1", agent: "a2")?.avatar)
    #expect(finch.eyes == .round && finch.mouth == .smile && finch.tilt == 20)
    // An installed agent and a person have none.
    #expect(ws.author("bot")?.avatar == nil && ws.author("u1")?.avatar == nil)
    #expect(AgentLook.darkInk(on: "#F1F4DC") && !AgentLook.darkInk(on: "#0A5B83"))
}
