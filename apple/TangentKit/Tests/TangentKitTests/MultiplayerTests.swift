import Foundation
import Testing
@testable import TangentKit

@Test func multiplayerDecodesHumanReview() throws {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    let item = try decoder.decode(AgentWorkItem.self, from: Data("""
    {"id":"w","issue_id":"i","brief":"Requirements","worker":"a","version":9,"status":"review",
     "shared":{"together":true,"require_pr":true,"peer_status":"done","document":"Plan","pull_request":"https://github.com/example/app/pull/3"},
     "team":[{"id":"a","role":"lead","name":"Coder","state":"working"},
      {"id":"b","role":"peer","name":"QA","state":"done","assignment":"Test","summary":"One order","evidence":"Log"},
      {"id":"c","role":"peer","name":"Docs","state":"queued","assignment":"Explain"},{"id":"d","role":"peer","name":null,"state":"approved"}],
     "activity":[{"version":9,"actor":"a","action":"submitted a result","at_ms":123}],
     "media":[{"id":"4b4243bc-c9bb-4dd9-93ff-37dfafd5c90b","actor":"b","filename":"Recording.mp4","version":8}]}
    """.utf8))
    #expect(item.shared?.requirePr == true)
    #expect(item.shared?.peerStatus == "done")
    #expect(item.teammates.map(\.id) == ["b", "c", "d"] && item.teammates[0].summary == "One order")
    #expect(item.progress == (1, 3))
    #expect(item.activity?.first?.atMs == 123)
    let url = try #require(URL(string: "https://tangent.example"))
    let file = try #require(item.media?.first?.preview(server: url))
    #expect(ReviewEvidence.uploadPath(file.url, server: url) == "/api/files/4b4243bc-c9bb-4dd9-93ff-37dfafd5c90b")
    #expect(AgentWorkItem.Media(id: "../secret", filename: "Screenshot.png", actor: "a", version: 1).preview(server: url) == nil)
}

@Test func multiplayerSaysWhatWaitsForThePerson() throws {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    func item(_ status: String, _ more: String = "") throws -> AgentWorkItem {
        try decoder.decode(AgentWorkItem.self, from: Data(#"{"id":"w","issue_id":"i","brief":"B","worker":"a","version":2,"status":"\#(status)"\#(more)}"#.utf8))
    }
    let team = #", "team":[{"id":"a","role":"lead","name":"Coder","state":"stalled","available":false},{"id":"b","role":"peer","name":"QA","state":"queued","late":true},{"id":"c","role":"reviewer","name":"Check","state":"approved"}]"#
    let stuck = try item("working", team + #", "needs_you":[{"reason":"question","from":"QA","question":"Which region?","reply_to":7},{"reason":"agent_stalled","agent":"Coder"},{"reason":"not_started","agent":"QA"}]"#)
    #expect(stuck.needs.map(\.text) == ["QA asks: Which region?", "Coder has stopped", "QA has not started. Its computer may be off"])
    #expect(stuck.needs[0].replyTo == 7 && stuck.stuck.map(\.id) == ["a", "b"] && stuck.stuck[0].available == false && stuck.stuck[1].available == nil)
    #expect(try item("accepted", team).stuck.isEmpty)
    // A server from before `needs_you`.
    #expect(try item("review").needs.count == 1 && item("question").needs.count == 1 && item("working").needs.isEmpty)

    func checks(_ state: String) throws -> String {
        try #require(item("review", #", "pull_request_state":{"submitted":null,"checks":{"state":"\#(state)","failing":["lint","test"]}}"#).pullRequestState).text
    }
    #expect(try checks("passed") == "Checks passed" && checks("failed") == "Checks failed: lint, test")
    #expect(try checks("unknown") == "Checks are not known" && checks("something new") == "Checks are not known")
}

@Test func agentsThatTakeNoWorkFromMeAreNotOffered() {
    func agent(_ id: String, _ more: [String: JSON]) -> User {
        User(row: ["id": .string(id), "name": .string(id), "agent": .object(["assignable": .bool(true)].merging(more) { $1 })])!
    }
    let all = [agent("open", [:]), agent("mine", ["only_for": .string("me")]), agent("theirs", ["only_for": .string("you")]), agent("paused", ["paused": .bool(true)])]
    #expect(AgentSessionRules.agents(all, team: "t", me: "me").map(\.id) == ["mine", "open"])
    #expect(AgentSessionRules.agents(all, team: "t").map(\.id) == ["open"])
}

@Test func multiplayerSuggestionsIgnoreSelfReferencesAndUnknownIDs() throws {
    let candidates = [RelatedWork.Candidate(id: "a", title: "Checkout"), .init(id: "b", title: "Orders")]
    let matches = try RelatedWork.parse(Data("""
    {"pairs":[{"a":1,"b":0,"reason":"Orders"},{"a":0,"b":1,"reason":"same"},
    {"a":0,"b":0,"reason":"self"},{"a":1,"b":5,"reason":"missing"},{"a":-1,"b":0,"reason":"unknown"}]}
    """.utf8), candidates: candidates)
    #expect(matches == [RelatedWork(first: "a", second: "b", reason: "Orders")])
}
