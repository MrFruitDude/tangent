import Foundation
import Testing
@testable import TangentKit

// The shared ViewFilter cases in server/tests/fixtures/viewfilter.json. The Rust evaluator
// (server/src/viewfilter.rs) runs the same file in `cargo test` (tests/viewfilter.rs), so the
// app's lists and the server's rules agree on which issues a filter picks.

private let fixtureURL = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent()
    .appendingPathComponent("server/tests/fixtures/viewfilter.json")

private func fixture() throws -> [String: JSON] {
    try #require(FastJSON.parse(try Data(contentsOf: fixtureURL))?.object)
}

@MainActor
private func workspace(_ fx: [String: JSON]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    let entities = try #require(fx["entities"]?.object)
    ws.replaceAll(entities: entities.mapValues { ($0.array ?? []).compactMap(\.object) }, seq: 1)
    ws.meId = fx["viewer"]?.string
    return ws
}

@MainActor
@Test func sharedViewFilterFixtureMatchesRust() throws {
    let fx = try fixture()
    let ws = try workspace(fx)
    let cases = try #require(fx["cases"]?.array)
    #expect(cases.count >= 50)
    var failures: [String] = []
    for c in cases {
        let o = try #require(c.object)
        let name = o["name"]?.string ?? "?"
        let filterData = try JSONEncoder().encode(try #require(o["filter"]))
        let filter = try JSONDecoder().decode(ViewFilter.self, from: filterData)
        let now = try #require(Dates.parse((o["now"] ?? fx["now"])?.string))
        let zone = try #require(TimeZone(identifier: (o["timeZone"] ?? fx["timeZone"])?.string ?? ""))
        let got = ws.issues.values.filter { filter.matches($0, in: ws, now: now, timeZone: zone) }.map(\.id).sorted()
        let want = (o["expect"]?.array ?? []).compactMap(\.string)
        if got != want { failures.append("\(name): got \(got), want \(want)") }
    }
    #expect(failures.isEmpty, "\(failures.joined(separator: "\n"))")
}

@MainActor
@Test func sharedFixtureFiltersEncodeBackUnchanged() throws {
    // v1 filters (no groups, no timeZone) encode exactly as before.
    for c in try #require(try fixture()["cases"]?.array) {
        let raw = try #require(c.object?["filter"])
        let filter = try JSONDecoder().decode(ViewFilter.self, from: try JSONEncoder().encode(raw))
        let again = try #require(FastJSON.parse(try JSONEncoder().encode(filter)))
        #expect(again == raw, "\(c.object?["name"]?.string ?? "")")
    }
}
