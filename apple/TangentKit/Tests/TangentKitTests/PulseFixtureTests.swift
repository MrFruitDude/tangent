import Foundation
import Testing
@testable import TangentKit

// The shared update-feed cases in server/tests/fixtures/pulse_feed.json. The server
// (server/src/pulse.rs) runs the same file in `cargo test` (tests/pulse_fixture.rs), so the
// feed the app computes from its replica and the server's feed can't drift apart.

private let fixtureURL = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent()
    .appendingPathComponent("server/tests/fixtures/pulse_feed.json")

@MainActor
@Test func sharedPulseFixtureMatchesTheServer() throws {
    let fx = try #require(FastJSON.parse(try Data(contentsOf: fixtureURL))?.object)
    let entities = try #require(fx["entities"]?.object)
    let cases = try #require(fx["cases"]?.array)
    #expect(cases.count >= 15)
    var failures: [String] = []
    for c in cases {
        let o = try #require(c.object)
        let name = o["name"]?.string ?? "?"
        let viewer = try #require((o["viewer"] ?? fx["viewer"])?.string)
        var rows = entities.mapValues { ($0.array ?? []).compactMap(\.object) }
        rows["user_preferences"] = [["id": "pref", "user_id": .string(viewer), "key": "pulse", "value": o["prefs"] ?? .object([:])]]
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.replaceAll(entities: rows, seq: 1)
        ws.meId = viewer
        ws.initiativesEnabled = o["initiatives"]?.bool ?? true
        let tab = try #require(o["tab"]?.string.flatMap(PulseTab.init(rawValue:)))
        let now = try #require(Dates.parse((o["now"] ?? fx["now"])?.string))
        let got = ws.pulseFeed(tab, feed: o["feed"]?.string, now: now).map { String($0.id.dropFirst(2)) }
        let want = (o["expect"]?.array ?? []).compactMap(\.string)
        if got != want { failures.append("\(name): got \(got), want \(want)") }
    }
    #expect(failures.isEmpty, "\(failures.joined(separator: "\n"))")
}
