import Foundation
import Testing
@testable import TangentKit

private func now(_ json: String) throws -> AgentNow { try JSONDecoder().decode(AgentNow.self, from: Data(json.utf8)) }
private let at = Dates.parse("2026-12-29T12:00:00.000Z")!

@Test func anAgentsPageSaysWhatItWorksOn() throws {
    let working = try now(#"{"version":3,"state":"working","text":"Adding agent teams","issue_id":"i1","since":"2026-12-29T11:46:00.000Z","seen_at":"2026-12-29T11:59:50.000Z","branch":"feature/x","steps":[]}"#)
    #expect(working.title(owner: "Sam", mine: true) == "Working")
    #expect(working.headline == "Adding agent teams" && working.time(at) == "for 14 min")

    let waiting = try now(#"{"version":4,"state":"waiting","text":"Which of the two?","issue_id":null,"since":"2026-12-29T09:30:00.000Z","seen_at":"2026-12-29T09:30:00.000Z","branch":null,"steps":[]}"#)
    #expect(waiting.title(owner: "Sam", mine: true) == "Waiting for you")
    #expect(waiting.title(owner: "Sam", mine: false) == "Waiting for Sam")
    #expect(waiting.time(at) == "for 2 h")

    let away = try now(#"{"version":5,"state":"idle","text":"Adding agent teams","issue_id":null,"since":"2026-12-29T09:30:00.000Z","seen_at":"2026-12-26T12:00:00.000Z","branch":null,"steps":[]}"#)
    #expect(away.headline == "Last worked on: Adding agent teams" && away.time(at) == "last seen 3 days ago")
}

@Test func anAgentThatSaidNothing() throws {
    let blank = try now(#"{"version":0,"state":"idle","text":null,"issue_id":null,"since":null,"seen_at":null,"branch":null,"steps":[]}"#)
    #expect(blank.isBlank && blank.headline == nil && blank.time(at) == nil)
    // It works, but never said on what. A state this app doesn't know reads as away.
    let quiet = try now(#"{"version":1,"state":"working","text":null,"issue_id":null,"since":null,"seen_at":"2026-12-29T11:59:55.000Z","branch":null,"steps":[]}"#)
    #expect(!quiet.isBlank && quiet.headline == "It hasn't said what it is working on" && quiet.time(at) == nil)
    #expect(try now(#"{"version":1,"state":"asleep","text":null,"issue_id":null,"since":null,"seen_at":"2026-12-29T11:59:55.000Z","branch":null,"steps":[]}"#).state == .idle)
}

@Test func theBoardGetsOneLinePerAgent() throws {
    let v = try JSONDecoder().decode(AgentLines.self, from: Data(#"{"version":7,"lines":{"a1":{"kind":"thought","text":"Two edits arrive at once","at":"2026-12-29T11:59:50.000Z"},"a2":{"kind":"dance","text":"Something new","at":"2026-12-29T11:59:50.000Z"},"a3":{"kind":"run","at":null}}}"#.utf8))
    #expect(v.version == 7 && v.lines.keys.sorted() == ["a1", "a2"], "one that can't be read doesn't cost the others")
    #expect(v.lines["a1"]?.glyph == "sparkle" && v.lines["a2"]?.glyph == "circle-dot")
}

@Test func theLatestStepsComeLastAndOnce() throws {
    let step = { (n: Int) in #"{"kind":"thought","text":"T\#(n)","at":"2026-12-29T11:59:0\#(n).000Z"}"# }
    let v = try now(#"{"version":1,"state":"working","text":null,"issue_id":null,"since":null,"seen_at":null,"branch":null,"steps":[\#([1, 2, 3, 3, 4, 5].map(step).joined(separator: ","))]}"#)
    #expect(v.latest(4).map(\.text) == ["T2", "T3", "T4", "T5"])
    #expect(AgentNow.ago(v.steps[5].date, at) == "50 s ago" && AgentNow.ago(at, at) == "now" && AgentNow.ago(at.addingTimeInterval(-200), at) == "3 min ago")
}
