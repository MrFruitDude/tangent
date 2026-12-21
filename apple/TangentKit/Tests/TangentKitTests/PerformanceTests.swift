import Foundation
import Testing
@testable import TangentKit

/// Timings against a large workspace:
/// `tangent-server --db perf.db --demo --demo-scale 10000 --addr 127.0.0.1:7879`, then
/// `TANGENT_PERF_SERVER=http://127.0.0.1:7879 swift test --filter Performance`
@MainActor
@Test(.enabled(if: ProcessInfo.processInfo.environment["TANGENT_PERF_SERVER"] != nil))
func performanceAtScale() async throws {
    let env = ProcessInfo.processInfo.environment
    let config = ServerConfig(url: URL(string: env["TANGENT_PERF_SERVER"]!)!, token: env["TANGENT_TEST_TOKEN"] ?? "tangent_dev_token")
    let path = FileManager.default.temporaryDirectory.appendingPathComponent("tangent-perf-\(UUID()).db").path
    defer { try? FileManager.default.removeItem(atPath: path) }

    func ms(_ d: Duration) -> String { String(format: "%.1f ms", Double(d.components.attoseconds) / 1e15 + Double(d.components.seconds) * 1000) }
    let clock = ContinuousClock()

    let ws = Workspace(store: try LocalStore(path: path))
    let sync = SyncEngine(workspace: ws)
    sync.connect(config)
    let t0 = clock.now
    while ws.issues.count < 10_000 {
        try await Task.sleep(nanoseconds: 5_000_000)
        if clock.now - t0 > .seconds(30) { Issue.record("bootstrap timed out"); return }
    }
    let bootstrap = clock.now - t0
    sync.disconnect()

    let team = try #require(ws.sortedTeams.first)
    let g0 = clock.now
    let groups = ws.groupedByState(IssueFilter(teamId: team.id))
    let grouping = clock.now - g0
    let rows = groups.reduce(0) { $0 + $1.issues.count }

    // Full-text search: the first query builds the index over titles, descriptions and comments.
    let s0 = clock.now
    _ = ws.searchIssues("speed up inbox")
    let searchFirst = clock.now - s0
    let s1 = clock.now
    let found = ws.searchIssues("inbox")
    _ = ws.searchIssues("\"sync engine\"")
    _ = ws.searchIssues("tng-42")
    let search = (clock.now - s1) / 3

    let u0 = clock.now
    ws.setPriority([groups[0].issues[0].id], .urgent)
    let edit = clock.now - u0

    let r0 = clock.now
    let reopened = Workspace(store: try LocalStore(path: path))
    let coldLoad = clock.now - r0
    #expect(reopened.issues.count == ws.issues.count)

    print("""
    PERF issues=\(ws.issues.count) team_rows=\(rows)
    PERF bootstrap (network + decode + persist): \(ms(bootstrap))
    PERF cold load from local replica:           \(ms(coldLoad))
    PERF group one team by status:              \(ms(grouping))
    PERF search, first query (builds index):     \(ms(searchFirst))
    PERF search, later queries (average of 3):   \(ms(search)) (\(found.total) hits for "inbox", \(found.hits.count) shown)
    PERF optimistic edit (apply + outbox write): \(ms(edit))
    """)
    #expect(grouping < .milliseconds(50))
    #expect(edit < .milliseconds(16))
    #expect(search < .milliseconds(100))
    #expect(found.hits.count <= Workspace.searchCap)
}
