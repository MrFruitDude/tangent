import Foundation
import Testing
@testable import TangentKit

private let at = Dates.parse("2026-12-29T12:00:00.000Z")!

@MainActor private func workspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    let agent = { (id: String, owner: String, name: String, harness: String?, model: String?, machine: String) -> Row in
        ["id": .string(id), "owner_id": .string(owner), "name": .string(name), "color": "#112233", "harness": harness.map { .string($0) } ?? .null, "model": model.map { .string($0) } ?? .null, "machine": .string(machine), "introduced": true]
    }
    ws.replaceAll(entities: [
        "users": [["id": "me", "name": "Sam Ito", "active": true], ["id": "u2", "name": "Robin Doe", "active": true]],
        "teams": [["id": "t1", "key": "ENG", "name": "Engineering"], ["id": "t2", "key": "OPS", "name": "Operations"]],
        "projects": [["id": "p1", "name": "Sync v2", "team_ids": ["t1"]]],
        "agent_identities": [
            agent("a1", "me", "Harbor", "Codex", "GPT-6", "mini"), agent("a2", "u2", "Ridge", "Claude Code", "Claude Opus 5.6", "mbp"),
            agent("a3", "me", "Fern", "claude code cli", "Opus 5.6", "mini"), agent("a4", "me", "Quill", nil, nil, "mini"),
        ],
        "agent_teams": [["id": "at1", "agent_id": "a4", "team_id": "t2"]],
    ], seq: 1)
    ws.meId = "me"
    return ws
}

private func board(_ columns: [String: [String]], idleCount: Int? = nil) throws -> AgentBoard {
    let all = ["working", "waiting", "idle", "closed"].map { s in
        let cards = (columns[s] ?? []).map { #"{"state":"\#(s)",\#($0)}"# }
        return #"{"state":"\#(s)","count":\#(s == "idle" ? idleCount ?? cards.count : cards.count),"cards":[\#(cards.joined(separator: ","))]}"#
    }
    return try JSONDecoder().decode(AgentBoard.self, from: Data(#"{"columns":[\#(all.joined(separator: ","))],"recheck_in":301,"days":30}"#.utf8))
}

@MainActor @Test func theBoardGroupsByStatusAgentTeamAndProject() throws {
    let ws = try workspace()
    let b = try board([
        "working": [#""id":"1","agent_id":"a2","actor_id":"u2","line":"Icons","team_ids":["t2"]"#, #""id":"2","agent_id":"a1","actor_id":"me","line":"Relay","team_ids":["t1"],"project":{"id":"p1","name":"Sync v2"}"#],
        "waiting": [#""id":"3","agent_id":"a1","actor_id":"me","line":"Which?","team_ids":["t1"],"need":{"person":"me","reason":"question"}"#],
        "idle": [#""id":"4","agent_id":"a4","actor_id":"me""#, #""id":"5","agent_id":"a3","actor_id":"me""#],
    ], idleCount: 12)
    let status = ws.lanes(b, by: .status)
    #expect(status.map(\.title) == ["Working", "Waiting", "Idle", "Closed"] && status.map(\.count) == [2, 1, 12, 0])
    #expect(b.column(.idle).more == 10 && b.recheckIn == 301)
    let agents = ws.lanes(b, by: .agent)
    // Those at work first, each by name, and what waits on top.
    #expect(agents.map(\.title) == ["Harbor", "Ridge", "Fern", "Quill"] && agents[0].cards.map(\.id) == ["3", "2"])
    // An agent without an issue is in its own team's column.
    #expect(ws.lanes(b, by: .team).map { "\($0.title) \($0.count)" } == ["Engineering 2", "Operations 2", "No team 1"])
    #expect(ws.lanes(b, by: .project).map { "\($0.title) \($0.count)" } == ["Sync v2 1", "No project 4"])
}

@MainActor @Test func aCardSaysWhatAndForWhom() throws {
    let ws = try workspace()
    let b = try board([
        "working": [
            #""id":"1","agent_id":"a1","line":"Fixing it","since":"2026-12-29T11:46:00.000Z","seen_at":"2026-12-29T11:59:00.000Z""#,
            #""id":"2","agent_id":"a1","since":null,"did":{"seq":9,"at":"2026-12-29T11:59:00.000Z","actor_id":"me","agent_id":"a1","kind":"created","entity":"comments","excerpt":"Seen it","target":{"entity":"issues","id":"i1","title":"Ship it"}}"#,
        ],
        "waiting": [
            #""id":"3","agent_id":"a1","need":{"person":"me","reason":"question"},"since":"2026-12-29T09:30:00.000Z""#,
            #""id":"4","agent_id":"a2","need":{"person":"u2","reason":"review"}"#, #""id":"5","actor_id":"x","teammate":true"#,
        ],
        "idle": [#""id":"6","actor_id":"x","started_by":"me","seen_at":"2026-12-29T11:00:00.000Z""#],
    ])
    let c = b.cards
    #expect(c.map(ws.headline) == ["Fixing it", "Commented: Seen it", "Waiting", "Waiting", "Waiting", "Hasn’t started yet"])
    #expect(c.map(ws.waitsFor) == [nil, nil, "Needs your answer", "Waiting for Robin Doe’s review", "Waiting for another agent", nil])
    #expect(c.map { $0.needs("me") } == [false, false, true, false, false, false])
    #expect(c.map { $0.time(at) } == ["14 min", nil, "2 h", nil, nil, "1 h ago"])
    #expect(c[0].timeSentence(at) == "Working for 14 min" && c[5].timeSentence(at) == "Last heard from 1 h ago")
    // A state this app doesn't know is not called working.
    #expect(try JSONDecoder().decode(AgentCard.self, from: Data(#"{"id":"1","state":"asleep"}"#.utf8)).state == .idle)
}

@MainActor @Test func theFilterIsAskedForInTheWordsAgentsUse() throws {
    let ws = try workspace()
    var f = AgentFilter()
    #expect(f.isEmpty && ws.query(f).isEmpty)
    f.toggle(.agent, "a1"); f.toggle(.agent, "a2"); f.toggle(.machine, "Sam’s Mac + dock"); f.toggle(.period, "24h"); f.toggle(.period, "7d")
    f.text = "  lost   edit "
    #expect(ws.query(f).map { "\($0.name)=\($0.value ?? "")" } == ["agent=a1", "agent=a2", "machine=Sam’s Mac + dock", "last=7d", "q=lost edit"])
    #expect(ws.query(f).asQuery.contains("%2B") && !ws.query(f).asQuery.contains("+"))
    #expect(ws.agentFilterTitle(f, .agent) == "2 agents" && ws.agentFilterTitle(f, .period) == "In the last 7 days")
    #expect(f.fields == [.agent, .machine, .period])

    // One logo stands for every way to write the program.
    let models = ws.agentFilterOptions(.model)
    #expect(models.map(\.title) == ["Claude", "Codex", "6", "Opus 5.6"] || models.map(\.title) == ["Claude", "Codex", "GPT-6", "Opus 5.6"], "\(models.map(\.title))")
    var claude = AgentFilter()
    claude.toggle(.model, models[0].id)
    #expect(ws.query(claude).compactMap(\.value) == [#"["Claude Code",null,"Claude Opus 5.6"]"#, #"["claude code cli",null,"Opus 5.6"]"#])
    claude[.model] = ["provider:Gone"]
    #expect(ws.query(claude).compactMap(\.value) == [AgentRuns.nobody])
}

@MainActor @Test func aFilterIsRememberedAndItsValuesAreNamed() throws {
    let ws = try workspace()
    var f = AgentFilter()
    f.toggle(.owner, "u2"); f.toggle(.project, "gone"); f.text = "sync"
    #expect(AgentFilter(stored: f.stored) == f)
    #expect(AgentFilter(stored: nil).isEmpty && AgentFilter(stored: "?").isEmpty)
    #expect(AgentFilter(stored: #"{"picked":{"mood":["good"]},"text":""}"#).isEmpty)
    #expect(ws.agentFilterTitle(f, .owner) == "Robin Doe" && ws.agentFilterTitle(f, .project) == "A project")
    f.toggle(.owner, "u2"); f.toggle(.project, "gone"); f.text = " "
    #expect(f.isEmpty)
    #expect(ws.agentFilterOptions(.agent, recent: ["a2", "a4"]).map(\.title) == ["Ridge", "Quill", "Fern", "Harbor"])
    #expect(ws.agentFilterOptions(.owner).map(\.title) == ["Robin Doe", "Sam Ito"] && ws.agentFilterOptions(.machine).map(\.title) == ["mbp", "mini"])
    #expect(ws.agentFilterOptions(.agentTeam).map(\.title) == ["Operations"] && ws.agentFilterOptions(.state).count == 4)
}
