import Foundation
import Testing
@testable import TangentKit

@MainActor private func workspace() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Sam Ito", "active": true]],
        "teams": [
            ["id": "t1", "key": "SYNC", "name": "Sync", "color": "#F1F4DC", "icon": "zap", "description": "Keeps devices in step."],
            ["id": "t2", "key": "APP", "name": "Apps", "color": "#30A46C", "icon": "", "description": ""],
            ["id": "t3", "key": "OLD", "name": "Old", "retired_at": "2026-12-01T10:00:00.000Z"],
        ],
        "agent_identities": [
            ["id": "a1", "owner_id": "u1", "name": "Harbor"],
            ["id": "a2", "owner_id": "u1", "name": "Ridge"],
        ],
        "agent_teams": [
            ["id": "m1", "agent_id": "a1", "team_id": "t1", "role": "Hunts lost writes", "created_at": "2026-12-29T10:00:00.000Z"],
            ["id": "m2", "agent_id": "a2", "team_id": "t1", "created_at": "2026-12-29T11:00:00.000Z"],
            ["id": "m3", "agent_id": "a1", "team_id": "t2", "created_at": "2026-12-29T10:00:00.000Z"],
            ["id": "m4", "agent_id": "a1", "team_id": "t3", "created_at": "2026-12-29T10:00:00.000Z"],
            // Someone whose profile, or a team, this device doesn't have.
            ["id": "m5", "agent_id": "gone", "team_id": "t1", "created_at": "2026-12-29T10:00:00.000Z"],
            ["id": "m6", "agent_id": "a2", "team_id": "hidden", "created_at": "2026-12-29T10:00:00.000Z"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func aTeamShowsItsAgentsAndAnAgentItsTeams() throws {
    let ws = try workspace()
    #expect(ws.agents(inTeam: "t1").map(\.agent.name) == ["Ridge", "Harbor"])
    #expect(ws.agents(inTeam: "t1").last?.role == "Hunts lost writes")
    #expect(ws.teams(ofAgent: "a1").map(\.team.name) == ["Apps", "Sync"])
    #expect(ws.teams(ofAgent: "a2").map(\.team.name) == ["Sync"])
    #expect(TeamCount.text(members: 1, agents: 0) == "1 member" && TeamCount.text(members: 3, agents: 1) == "3 members · 1 agent")
}

@MainActor @Test func aTeamsLookIsReadAndEmptyMeansNone() throws {
    let ws = try workspace()
    let (sync, apps) = (try #require(ws.teams["t1"]), try #require(ws.teams["t2"]))
    #expect(sync.icon == "zap" && sync.description == "Keeps devices in step." && sync.wantsDarkInk)
    #expect(apps.icon == nil && apps.description == nil && !apps.wantsDarkInk)
}

@MainActor @Test func teamStepsReadAsSentences() throws {
    let ws = try workspace()
    let step = { (more: String) throws -> [String] in
        let json = #"{"seq":3,"at":"2026-12-29T10:00:00.000Z","actor_id":"u1","agent_id":"a1","target":{"entity":"teams","id":"t1","title":"Sync"},\#(more)}"#
        return ws.steps(try JSONDecoder().decode(AgentActivityEntry.self, from: Data(json.utf8)))
    }
    #expect(try step(#""kind":"created","entity":"teams""#) == ["Created the team"])
    #expect(try step(#""kind":"created","entity":"agent_teams""#) == ["Joined the team"])
    #expect(try step(#""kind":"changed","entity":"teams","changes":[{"field":"name","from":"S","to":"Sync"},{"field":"description"},{"field":"icon","from":null,"to":"zap"}]"#)
        == ["Renamed the team to “Sync”", "Updated the description", "Changed the icon"])
}
