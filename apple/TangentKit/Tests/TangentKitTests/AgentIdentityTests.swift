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
    // What its activity is asked for by, and back.
    #expect(harbor.who == "a1" && bot.who == "bot" && sam.who == nil)
    #expect(ws.agent("a1") == harbor && ws.agent("bot") == bot && ws.agent("u1") == nil && ws.agent("gone") == nil)
}

@MainActor @Test func aNumberedAgentDoesNotRepeatWhoseItIs() throws {
    let ws = try fixture()
    let row: Row = ["id": "a3", "owner_id": "u1", "name": "Sam's agent #7", "avatar": ["eyes": "round"], "introduced": false]
    ws.apply(ops: [Op(seq: 2, entity: "agent_identities", id: "a3", kind: "create", data: row)])
    let a = try #require(ws.author("u1", agent: "a3"))
    #expect(a.name == "Sam's agent #7" && a.kindTitle == "No name yet" && a.signature == "Sam's agent #7")
    // The stand-in many agents share still says whose it is. A numbered one that takes a name does too.
    ws.apply(ops: [Op(seq: 3, entity: "agent_identities", id: "a4", kind: "create", data: ["id": "a4", "owner_id": "u1", "name": "Unnamed agent", "introduced": false]),
                   Op(seq: 4, entity: "agent_identities", id: "a3", kind: "update", data: ["id": "a3", "owner_id": "u1", "name": "Buoy", "avatar": ["eyes": "round"], "introduced": true])])
    #expect(ws.author("u1", agent: "a4")?.kindTitle == "Sam Ito's agent" && ws.author("u1", agent: "a3")?.signature == "Buoy (Sam Ito's agent)")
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

@Test func whatAnAgentRunsOnReadsLikeAModelPicker() throws {
    func agent(_ more: Row) throws -> AgentIdentity {
        try #require(AgentIdentity(row: ["id": "a", "owner_id": "u", "name": "Harbor"].merging(more) { $1 }))
    }
    let opus = try agent(["model": "Claude Opus 5.6", "effort": "high", "harness": "Claude Code"])
    #expect(opus.runsOn?.id == "claude" && opus.modelTitle == "Opus 5.6" && opus.effortTitle == "High")
    let sol = try agent(["model": "GPT-6.2 Sol", "effort": "xhigh", "harness": "Codex"])
    #expect(sol.runsOn?.id == "codex" && sol.modelTitle == "6.2 Sol" && sol.effortTitle == "Extra High")
    // The program it runs in, then a service, then the model's maker.
    #expect(try agent(["model": "Claude Opus 5.6", "harness": "Cursor", "provider": "Anthropic"]).runsOn?.id == "cursor")
    #expect(try agent(["model": "gpt-6-codex", "provider": "OpenRouter"]).runsOn?.id == "openrouter")
    #expect(try agent(["model": "Claude Opus 5.6", "provider": "Anthropic"]).runsOn?.id == "claude")
    #expect(try agent(["model": "Qwen3 Coder", "harness": "Homemade"]).runsOn?.id == "qwen-code")
    let homemade = try agent(["model": "Metalmark 2", "harness": "Homemade"])
    #expect(homemade.runsOn?.hasLogo == false && homemade.runsOn?.title == "Homemade" && homemade.modelTitle == "Metalmark 2")
    let quiet = try agent([:])
    #expect(quiet.runsOn == nil && quiet.modelTitle == nil && quiet.effortTitle == nil)
}

@Test func providersAreRecognisedByWhatAgentsCallThem() {
    // T3 Code's names, its ids and what the programs call themselves.
    for (said, id) in [
        ("Claude Code", "claude"), ("claudeAgent", "claude"), ("Codex CLI 0.9", "codex"), ("T3 Code (Codex)", "codex"), ("Cursor", "cursor"),
        ("Grok Build", "cursor"), ("Grok", "grok"), ("OpenCode", "opencode"), ("GitHub Copilot", "copilot"), ("githubCopilot", "copilot"),
        ("Copilot CLI", "copilot"), ("Antigravity", "antigravity"), ("fx", "fx"), ("Kiro CLI", "kiro"), ("Muse Code", "muse"), ("Pi", "pi"),
        ("Gemini CLI", "gemini"), ("fast-agent", "fast-agent"), ("Factory Droid", "factory-droid"), ("Mistral Vibe", "mistral-vibe"),
        ("VT Code", "vtcode"), ("Kimi Code", "kimi-code"), ("Open Router", "openrouter"), ("GLM Agent", "glm-acp-agent"),
    ] { #expect(AgentProvider.named(said)?.id == id, "\(said)") }
    for said in ["", "Project Nova", "Pilot", "T3 Code", "Metadata", "Open Interpreter"] { #expect(AgentProvider.named(said) == nil, "\(said)") }
    for provider in AgentProvider.all {
        #expect(AgentProvider.named(provider.id)?.id == provider.id || provider.id == "acp", "\(provider.id)")
    }
    #expect(Set(AgentProvider.all.map(\.id)).count == AgentProvider.all.count)
    #expect(AgentProvider.making("gemini-4-neon")?.id == "gemini" && AgentProvider.making("Metalmark 2") == nil)
}

@Test func modelNamesAreShortenedOnlyWhereTheLogoFillsIn() {
    func short(_ model: String, _ id: String) -> String { AgentProvider.shortName(model, beside: AgentProvider.all.first { $0.id == id }) }
    #expect(short("Claude Opus 5.6", "cursor") == "Opus 5.6" && short("Anthropic: Claude Opus 5.6", "openrouter") == "Opus 5.6")
    #expect(short("Gemini 4 Pro", "antigravity") == "4 Pro" && short("Gemini 4 Pro", "cursor") == "Gemini 4 Pro")
    #expect(short("GPT-6", "codex") == "GPT-6" && short("gpt-6-codex", "codex") == "gpt-6-codex" && short("GPT-6.2-Sol", "codex") == "6.2 Sol")
}

@Test func everyProviderHasItsLogo() throws {
    // The asset catalog is the apps', so read it from the checkout.
    let icons = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../../Shared/Resources/Icons.xcassets").standardizedFileURL
    let sets = try FileManager.default.contentsOfDirectory(atPath: icons.path).filter { $0.hasPrefix("provider.") }
    #expect(Set(sets) == Set(AgentProvider.all.map { "provider.\($0.id).imageset" }))
}
