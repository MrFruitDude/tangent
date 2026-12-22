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

@Test func multiplayerSuggestionsIgnoreSelfReferencesAndUnknownIDs() throws {
    let candidates = [RelatedWork.Candidate(id: "a", title: "Checkout"), .init(id: "b", title: "Orders")]
    let matches = try RelatedWork.parse(Data("""
    {"pairs":[{"a":1,"b":0,"reason":"Orders"},{"a":0,"b":1,"reason":"same"},
    {"a":0,"b":0,"reason":"self"},{"a":1,"b":5,"reason":"missing"},{"a":-1,"b":0,"reason":"unknown"}]}
    """.utf8), candidates: candidates)
    #expect(matches == [RelatedWork(first: "a", second: "b", reason: "Orders")])
}
