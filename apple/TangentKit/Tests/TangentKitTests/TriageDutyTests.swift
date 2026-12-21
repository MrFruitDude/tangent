import Foundation
import Testing
@testable import TangentKit

@MainActor
private func dutyFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [
            ["id": "u1", "name": "Maya Chen", "role": "admin", "active": true],
            ["id": "u2", "name": "Jonas Weber", "role": "member", "active": true],
            ["id": "u3", "name": "Priya Raman", "role": "member", "active": false],
            ["id": "u4", "name": "Leo Outsider", "role": "member", "active": true],
        ],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 0,
                   "triage_owner_ids": ["u3", "u2"], "triage_schedule": "Platform primary"]],
        "team_members": [
            ["id": "m1", "team_id": "t1", "user_id": "u1"],
            ["id": "m2", "team_id": "t1", "user_id": "u2"],
            ["id": "m3", "team_id": "t1", "user_id": "u3"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func triageDutyReadsTheTeamRow() throws {
    let ws = try dutyFixture()
    #expect(ws.teams["t1"]?.triageOwnerIds == ["u3", "u2"])
    #expect(ws.teams["t1"]?.triageSchedule == "Platform primary")
    // Priya is suspended: still listed on the row, but not on duty (the server skips her too).
    #expect(ws.triageOwners("t1").map(\.id) == ["u2"])
    #expect(ws.triageCandidates("t1").map(\.id) == ["u2", "u1"])
}

@MainActor @Test func triageDutyWritesTeamFields() throws {
    let ws = try dutyFixture()
    ws.toggleTriageOwner(team: "t1", "u1")
    #expect(ws.store.outbox().last?.data == ["triage_owner_ids": .array(["u3", "u2", "u1"])])
    #expect(ws.teams["t1"]?.triageOwnerIds == ["u3", "u2", "u1"])
    ws.toggleTriageOwner(team: "t1", "u2")
    #expect(ws.teams["t1"]?.triageOwnerIds == ["u3", "u1"])
    ws.setTriageSchedule(team: "t1", "  ")
    #expect(ws.store.outbox().last?.data == ["triage_schedule": .null])
    #expect(ws.teams["t1"]?.triageSchedule == nil)
    ws.setTriageSchedule(team: "t1", " Security on-call ")
    #expect(ws.teams["t1"]?.triageSchedule == "Security on-call")
}
