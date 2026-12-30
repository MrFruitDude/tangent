// Memory, disk and start time of TangentKit against a running server, without the app.
//
//   tangent-server --db /tmp/bench.db --demo --demo-scale 10000 --addr 127.0.0.1:7990
//   swift run -c release --package-path tools/sync-bench sync-bench sync  http://127.0.0.1:7990 TOKEN /tmp/replica.db
//   swift run -c release --package-path tools/sync-bench sync-bench start http://127.0.0.1:7990 TOKEN /tmp/replica.db
//
// `sync` starts from nothing and waits until live. `start` opens what the last run left on
// disk, which is what launching the app does. Memory is the kernel's physical footprint, the
// number Activity Monitor shows.
import Foundation
import TangentKit

func footprint(peak: Bool = false) -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let ok = withUnsafeMutablePointer(to: &info) { p in
        p.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    guard ok == KERN_SUCCESS else { return 0 }
    return Double(peak ? UInt64(info.ledger_phys_footprint_peak) : info.phys_footprint) / 1_048_576
}

func disk(_ path: String) -> Double {
    ["", "-wal"].reduce(0) { sum, tail in
        sum + Double((try? FileManager.default.attributesOfItem(atPath: path + tail)[.size] as? Int) ?? 0)
    } / 1_048_576
}

func line(_ name: String, _ value: Double, _ unit: String) { print(String(format: "%-34@ %9.1f %@", name as NSString, value, unit as NSString)) }

@MainActor func run() async throws {
    let args = CommandLine.arguments
    guard args.count >= 5, let url = URL(string: args[2]) else { print("usage: sync-bench sync|start URL TOKEN REPLICA"); exit(2) }
    let (mode, config, path) = (args[1], ServerConfig(url: url, token: args[3]), args[4])
    if mode == "sync" { for tail in ["", "-wal", "-shm"] { try? FileManager.default.removeItem(atPath: path + tail) } }
    line("empty process", footprint(), "MiB")
    let clock = ContinuousClock(), t0 = clock.now
    func ms(_ from: ContinuousClock.Instant) -> Double { let d = (clock.now - from).components; return Double(d.seconds) * 1000 + Double(d.attoseconds) / 1e15 }
    let ws = Workspace(store: try LocalStore(path: path))
    line("open what is on disk", ms(t0), "ms")
    let sync = SyncEngine(workspace: ws)
    sync.connect(config)
    while sync.status != .live {
        try await Task.sleep(nanoseconds: 5_000_000)
        if ms(t0) > 60_000 { print("not live after 60 s: \(sync.status)"); exit(1) }
    }
    line("until live", ms(t0), "ms")
    try await Task.sleep(nanoseconds: 1_000_000_000)
    line("memory, live", footprint(), "MiB")
    line("memory, peak", footprint(peak: true), "MiB")
    line("on disk", disk(path), "MiB")
    line("issues", Double(ws.issues.count), "")
    line("comments in memory", Double(ws.comments.count), "")
    let team = ws.sortedTeams[0]
    let t1 = clock.now
    let rows = ws.groupedByState(IssueFilter(teamId: team.id)).reduce(0) { $0 + $1.issues.count }
    line("group a team (\(rows) issues)", ms(t1), "ms")
    let t2 = clock.now
    ws.setPriority([ws.issues.values.first { $0.teamId == team.id }!.id], .high)
    line("edit, applied here", ms(t2), "ms")
    let t3 = clock.now
    let found = ws.searchIssues("inbox").total
    line("first search (\(found) hits)", ms(t3), "ms")
    line("memory after a search", footprint(), "MiB")
    // Opening: 20 issues that are only on the server, then the same ones from this disk.
    let view = UUID(), some = ws.issues.values.filter { !ws.isAtHand(.issue($0.id)) }.prefix(20).map(\.id)
    var slowest = 0.0, total = 0.0
    for id in some {
        let t = clock.now
        ws.hold(.issue(id), by: view)
        while !ws.hasDetail(.issue(id)) { try await Task.sleep(nanoseconds: 200_000) }
        slowest = max(slowest, ms(t)); total += ms(t)
        ws.release(.issue(id), by: view)
    }
    if !some.isEmpty {
        line("open from the server, average", total / Double(some.count), "ms")
        line("open from the server, slowest", slowest, "ms")
        ws.releaseMemory()
        let t = clock.now
        for id in some { ws.hold(.issue(id), by: view); precondition(ws.hasDetail(.issue(id))); ws.release(.issue(id), by: view) }
        line("open from this disk, average", ms(t) / Double(some.count), "ms")
    }
    ws.releaseMemory()
    malloc_zone_pressure_relief(nil, 0)
    line("memory in the background", footprint(), "MiB")
    while ws.pendingCount > 0 { try await Task.sleep(nanoseconds: 5_000_000) }
    sync.disconnect()
}

try await run()
