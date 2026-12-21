import Foundation
import Testing
@testable import TangentKit

@MainActor
private func fixture(store: LocalStore? = nil) throws -> Workspace {
    let ws = Workspace(store: try store ?? LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 2]],
        "workflow_states": [
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync engine", "state_id": "s-prog", "priority": 2, "sort_order": 2, "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Board view", "state_id": "s-todo", "priority": 1, "sort_order": 1, "label_ids": []],
        ],
    ], seq: 10)
    return ws
}

@MainActor
@Test func bootstrapDecodesAndGroups() throws {
    let ws = try fixture()
    #expect(ws.issues.count == 2)
    #expect(ws.identifier(ws.issues["i1"]!) == "TNG-1")
    let groups = ws.groupedByState(IssueFilter(teamId: "t1"))
    #expect(groups.map(\.state.name) == ["In Progress", "Todo"], "started before unstarted; empty groups hidden")
    #expect(ws.lastSeq == 10)
}

@MainActor
@Test func serverOpsUpdateAndDelete() throws {
    let ws = try fixture()
    ws.apply(ops: [
        Op(seq: 11, entity: "issues", id: "i1", kind: "upsert", data: ["id": "i1", "team_id": "t1", "number": 1, "title": "Renamed", "state_id": "s-done"]),
        Op(seq: 12, entity: "issues", id: "i2", kind: "delete", data: nil),
    ])
    #expect(ws.issues["i1"]?.title == "Renamed")
    #expect(ws.issues["i2"] == nil)
    #expect(ws.lastSeq == 12)
    // Replayed ops are ignored.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i1", kind: "upsert", data: ["id": "i1", "team_id": "t1", "title": "Old", "state_id": "s-done"])])
    #expect(ws.issues["i1"]?.title == "Renamed")
}

@MainActor
@Test func optimisticEditSurvivesStaleServerOp() throws {
    let ws = try fixture()
    ws.setPriority(["i1"], .urgent)
    #expect(ws.issues["i1"]?.priority == .urgent)
    #expect(ws.pendingCount == 1)
    // Another client's change arrives before ours is acknowledged.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i1", kind: "upsert", data: ["id": "i1", "team_id": "t1", "number": 1, "title": "Edited elsewhere", "state_id": "s-prog", "priority": 2])])
    #expect(ws.issues["i1"]?.title == "Edited elsewhere")
    #expect(ws.issues["i1"]?.priority == .urgent, "pending local edit stays on top")
}

@MainActor
@Test func staleMutateResponseDoesNotRegressNewerStreamState() throws {
    let ws = try fixture()
    let row: (String) -> Row = { ["id": "i1", "team_id": "t1", "number": 1, "title": .string($0), "state_id": "s-prog"] }
    // Our edit got seq 11, another device's edit seq 12; the stream delivers both first.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i1", kind: "upsert", data: row("Mine")),
                   Op(seq: 12, entity: "issues", id: "i1", kind: "upsert", data: row("Theirs"))])
    // Then our slow HTTP response arrives carrying op 11.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: "i1", kind: "upsert", data: row("Mine"))], advance: false)
    #expect(ws.issues["i1"]?.title == "Theirs")
    #expect(ws.lastSeq == 12)
    // A response that is ahead of the stream still applies immediately, without moving last_seq.
    ws.apply(ops: [Op(seq: 14, entity: "issues", id: "i1", kind: "upsert", data: row("Fresh"))], advance: false)
    #expect(ws.issues["i1"]?.title == "Fresh")
    #expect(ws.lastSeq == 12)
}

@MainActor
@Test func serverEchoOfPendingCreateKeepsAssignedNumber() throws {
    let ws = try fixture()
    let id = ws.createIssue(teamId: "t1", title: "Echo")
    // The server's op for our create arrives on the stream before the HTTP ack.
    ws.apply(ops: [Op(seq: 11, entity: "issues", id: id, kind: "upsert", data: ["id": .string(id), "team_id": "t1", "number": 3, "title": "Echo", "state_id": "s-todo"])])
    #expect(ws.issues[id]?.number == 3)
    #expect(ws.identifier(ws.issues[id]!) == "TNG-3")
}

@MainActor
@Test func createIssueUsesDefaultStateAndPersistsAcrossLaunches() throws {
    let path = FileManager.default.temporaryDirectory.appendingPathComponent("tangent-\(UUID()).db").path
    defer { try? FileManager.default.removeItem(atPath: path) }
    var id = ""
    do {
        let ws = try fixture(store: try LocalStore(path: path))
        id = ws.createIssue(teamId: "t1", title: "Offline issue")
        #expect(ws.issues[id]?.stateId == "s-todo")
        #expect(ws.identifier(ws.issues[id]!) == "TNG-…")
    }
    let reopened = Workspace(store: try LocalStore(path: path))
    #expect(reopened.issues[id]?.title == "Offline issue", "outbox overlay restores unsent work")
    #expect(reopened.pendingCount == 1)
    #expect(reopened.issues["i1"]?.title == "Sync engine")
}

@MainActor
@Test func searchRanksIdentifierAndPrefix() throws {
    let ws = try fixture()
    #expect(ws.search("tng-2").first?.id == "i2")
    #expect(ws.search("sync").first?.id == "i1")
    #expect(ws.search("bdv").first?.id == "i2", "fuzzy subsequence")
    #expect(Fuzzy.matches("abc", "a-b-c"))
    #expect(!Fuzzy.matches("abd", "abc"))
}

/// End-to-end against a running server: `TANGENT_TEST_SERVER=http://127.0.0.1:7878 TANGENT_TEST_TOKEN=… swift test`
@MainActor
@Test(.enabled(if: ProcessInfo.processInfo.environment["TANGENT_TEST_SERVER"] != nil))
func liveSyncRoundTrip() async throws {
    let env = ProcessInfo.processInfo.environment
    let config = ServerConfig(url: URL(string: env["TANGENT_TEST_SERVER"]!)!, token: env["TANGENT_TEST_TOKEN"] ?? "tangent_dev_token")

    let a = SyncEngine(workspace: Workspace(store: try LocalStore.inMemory()))
    let b = SyncEngine(workspace: Workspace(store: try LocalStore.inMemory()))
    a.connect(config)
    b.connect(config)
    try await waitUntil { a.status == .live && b.status == .live }

    let team = try #require(a.workspace.sortedTeams.first)
    let title = "Live test \(UUID().uuidString.prefix(6))"
    let id = a.workspace.createIssue(teamId: team.id, title: title, priority: .high)
    #expect(a.workspace.issues[id]?.title == title, "visible instantly on device A")

    try await waitUntil { b.workspace.issues[id]?.number != nil }
    #expect(b.workspace.issues[id]?.title == title, "pushed to device B")
    try await waitUntil { a.workspace.issues[id]?.number != nil && a.workspace.pendingCount == 0 }

    b.workspace.deleteIssues([id])
    try await waitUntil { a.workspace.issues[id] == nil }
    a.disconnect()
    b.disconnect()
}

@MainActor
private func waitUntil(timeout: Double = 10, _ what: String = #function, line: Int = #line, _ condition: @MainActor () -> Bool) async throws {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() > deadline { Issue.record("timed out waiting at line \(line)"); throw CancellationError() }
        try await Task.sleep(nanoseconds: 50_000_000)
    }
}

@Test func fastDateParserMatchesFoundation() {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    for s in ["2026-12-07T23:40:10.957Z", "1999-02-28T00:00:00.000Z", "2024-02-29T12:34:56.001Z", "2031-07-01T09:05:07.5Z"] {
        let expected = f.date(from: s)!.timeIntervalSince1970
        #expect(abs(Dates.fast(s)!.timeIntervalSince1970 - expected) < 0.0005, "\(s)")
    }
    #expect(abs(Dates.fast("2026-01-02T03:04:05Z")!.timeIntervalSince1970 - ISO8601DateFormatter().date(from: "2026-01-02T03:04:05Z")!.timeIntervalSince1970) < 0.001)
    #expect(Dates.fast("not a date") == nil)
    #expect(Dates.fast("2026-12-07T23:40:10+02:00") == nil, "offsets fall back to the formatter")
}

@Test func fastJSONDistinguishesBoolsAndNumbers() {
    let row = FastJSON.parseRow(Data(#"{"a":true,"b":1,"c":1.5,"d":null,"e":["x"],"f":{"g":"h"}}"#.utf8))!
    #expect(row["a"] == .bool(true))
    #expect(row["b"] == .number(1))
    #expect(row["c"] == .number(1.5))
    #expect(row["d"] == .null)
    #expect(row["e"] == .array(["x"]))
    #expect(row["f"] == .object(["g": "h"]))
}

@MainActor
@Test func archivedIssuesAreHiddenFromLists() throws {
    let ws = try fixture()
    ws.apply(ops: [
        Op(seq: 11, entity: "issues", id: "i1", kind: "upsert",
           data: ["id": "i1", "team_id": "t1", "number": 1, "title": "Sync engine", "state_id": "s-prog",
                  "archived_at": "2026-12-07T12:00:00Z"]),
    ])
    #expect(ws.issues["i1"]?.archivedAt != nil)
    let groups = ws.groupedByState(IssueFilter(teamId: "t1"))
    #expect(groups.map(\.state.name) == ["Todo"], "the archived issue's group disappears with it")
}
