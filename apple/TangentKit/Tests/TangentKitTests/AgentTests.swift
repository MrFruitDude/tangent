import Foundation
import Testing
@testable import TangentKit

private let chatJSON = #"""
{"id":"c1","user_id":"u1","title":"Find login bugs","status":"working","created_at":"2026-12-09T10:00:00.000Z","updated_at":"2026-12-09T10:00:05.000Z",
"messages":[
 {"id":1,"chat_id":"c1","role":"user","content":"Find login bugs","meta":{"context":{"kind":"issue","id":"i1"},"selection":"Crash on paste"},"queued":false,"created_at":"2026-12-09T10:00:00.000Z"},
 {"id":2,"chat_id":"c1","role":"progress","content":"Searching issues for “login”","meta":{"tool":"search_issues","state":"done","detail":"1 issue"},"queued":false,"created_at":"2026-12-09T10:00:01.000Z"},
 {"id":3,"chat_id":"c1","role":"assistant","content":"Found **TNG-1**.","meta":null,"queued":false,"created_at":"2026-12-09T10:00:02.000Z"},
 {"id":4,"chat_id":"c1","role":"user","content":"File a fix","meta":null,"queued":false,"created_at":"2026-12-09T10:00:03.000Z"},
 {"id":5,"chat_id":"c1","role":"progress","content":"Creating issue “Fix”","meta":{"tool":"create_issue","state":"running"},"queued":false,"created_at":"2026-12-09T10:00:04.000Z"},
 {"id":6,"chat_id":"c1","role":"user","content":"Also iOS","meta":null,"queued":true,"created_at":"2026-12-09T10:00:05.000Z"},
 {"id":7,"chat_id":"c1","role":"user","content":"And Android","meta":null,"queued":true,"created_at":"2026-12-09T10:00:05.000Z"}
]}
"""#

private func decode<T: Decodable>(_ t: T.Type, _ s: String) throws -> T {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return try d.decode(T.self, from: Data(s.utf8))
}

@Test func agentTranscriptGroupsTurnsProgressAndQueuedFollowUps() throws {
    let chat = try decode(AgentChat.self, chatJSON)
    #expect(chat.working)
    let list = chat.messages ?? []
    #expect(list[0].meta?.selection == "Crash on paste")
    #expect(list[1].meta?.detail == "1 issue")
    let turns = AgentRules.turns(list)
    #expect(turns.count == 3)
    #expect(turns[0].asks.map(\.content) == ["Find login bugs"])
    #expect(turns[0].steps.count == 1 && turns[0].answer?.content == "Found **TNG-1**.")
    // The running turn has its question and a running step, no answer yet.
    #expect(turns[1].asks.map(\.content) == ["File a fix"] && turns[1].steps.first?.meta?.state == "running" && turns[1].answer == nil)
    // AI-60: follow-ups sent meanwhile wait together in a turn of their own.
    #expect(turns[2].asks.map(\.content) == ["Also iOS", "And Android"] && turns[2].asks.allSatisfy(\.queued))
    #expect(AgentRules.queueNote(list) == "2 messages queued. They go out when the current reply is done.")
    #expect(AgentRules.queueNote(Array(list.prefix(6))) == "1 message queued. It goes out when the current reply is done.")
    #expect(AgentRules.queueNote(Array(list.prefix(5))) == nil)
}

@Test func agentEventsParseAndMergeLiveRows() throws {
    #expect(AgentEvent.parse(Data(#"{"type":"ready"}"#.utf8)) == .ready)
    #expect(AgentEvent.parse(Data(#"{"type":"status","chat_id":"c1","status":"idle"}"#.utf8)) == .status(chatId: "c1", status: "idle"))
    #expect(AgentEvent.parse(Data(#"{"type":"delivered","chat_id":"c1"}"#.utf8)) == .delivered(chatId: "c1"))
    #expect(AgentEvent.parse(Data(#"{"type":"bogus"}"#.utf8)) == nil)
    let running = AgentEvent.parse(Data(#"{"type":"message","chat_id":"c1","message":{"id":5,"chat_id":"c1","role":"progress","content":"Creating issue","meta":{"tool":"create_issue","state":"running"},"queued":false,"created_at":""}}"#.utf8))
    guard case .message(let m) = running else { Issue.record("not a message"); return }
    var list = [AgentMessage(id: 4, chatId: "c1", role: "user", content: "File a fix")]
    list = AgentRules.merge(m, into: list)
    #expect(list.map(\.id) == [4, 5])
    // The same row again, finished: updated in place.
    var done = m
    done.meta?.state = "done"
    list = AgentRules.merge(done, into: list)
    #expect(list.count == 2 && list[1].meta?.state == "done")
    // Out-of-order arrival keeps id order.
    list = AgentRules.merge(AgentMessage(id: 3, chatId: "c1", role: "assistant", content: "x"), into: list)
    #expect(list.map(\.id) == [3, 4, 5])
}

@Test func agentMentionsInCommentsAndDescriptionsAreAnsweredInPlace() {
    let text = "Thanks for the repro.\n\n@Tangent summarize this thread as action items\n\nOther notes stay."
    let m = AgentRules.mention(in: text)
    #expect(m?.request == "summarize this thread as action items")
    let done = AgentRules.applyAnswer("- [ ] Reproduce\n- [ ] Fix\n", to: text)
    #expect(done?.text == "Thanks for the repro.\n\n- [ ] Reproduce\n- [ ] Fix\n\nOther notes stay.")
    #expect(done?.caret == ("Thanks for the repro.\n\n- [ ] Reproduce\n- [ ] Fix" as NSString).length)
    #expect(AgentRules.mention(in: "Hey @agent: draft goals")?.request == "draft goals")
    #expect(AgentRules.mention(in: "@TANGENT")?.request == "Help with this.")
    // Email addresses and longer handles are not the agent.
    #expect(AgentRules.mention(in: "mail me@tangent.dev") == nil)
    #expect(AgentRules.mention(in: "ping @tangentbot") == nil)
    #expect(AgentRules.mention(in: "nothing here") == nil)
}

@Test func agentHistoryGroupsByRecencyAndSelectionsAreTidied() throws {
    let now = AgentRules.parseDate("2026-12-09T12:00:00.000Z")!
    var cal = Calendar(identifier: .gregorian)
    cal.timeZone = TimeZone(identifier: "UTC")!
    func chat(_ id: String, _ at: String) -> AgentChat {
        AgentChat(id: id, title: id, status: "idle", createdAt: at, updatedAt: at, messages: nil, preview: nil)
    }
    let sections = AgentRules.historySections([chat("a", "2026-12-09T08:00:00.000Z"), chat("b", "2026-12-08T23:00:00.000Z"), chat("c", "2026-12-04T10:00:00.000Z"),
                                               chat("d", "2026-11-20T10:00:00.000Z"), chat("e", "2026-01-01T10:00:00.000Z")], now: now, calendar: cal)
    #expect(sections.map(\.title) == ["Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"])
    #expect(sections.map { $0.chats.map(\.id) } == [["a"], ["b"], ["c"], ["d"], ["e"]])
    #expect(AgentRules.selectionContext("  \n ") == nil)
    #expect(AgentRules.selectionContext("  Crash on paste\n") == "Crash on paste")
    #expect(AgentRules.selectionContext(String(repeating: "x", count: 5000))?.count == 4001)
    let s = try decode(AgentSettings.self, #"{"enabled":false,"block_guests":true,"workspace_guidance":"Sentence case.","personal_guidance":"","can_manage":true,"can_edit_workspace_guidance":true,"available":false,"unavailable_reason":"The agent is switched off"}"#)
    #expect(!s.enabled && s.blockGuests && s.canEditWorkspaceGuidance && s.unavailableReason == "The agent is switched off")
    let url = AgentAPI.streamURL(ServerConfig(url: URL(string: "https://t.example")!, token: "tok"))
    #expect(url?.absoluteString == "wss://t.example/api/agent/stream?token=tok")
}

@Test func agentImportPreviewAndContinuation() throws {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    func plan(_ offset: Int) throws -> AgentDocumentImport {
        let raw: [String: Any] = ["document_import": [
            "source": "notion", "reader": ["name": "Notion"], "destination": ["kind": "personal"],
            "offset": offset, "pages": (1...6).map { ["id": "\($0)", "title": "Page \($0)"] },
            "gaps": ["Comments stay in Notion."], "imported": [["id": "p1", "title": "Page 1"]]
        ] as [String: Any]]
        let meta = try decoder.decode(AgentMeta.self, from: JSONSerialization.data(withJSONObject: raw))
        return try #require(meta.documentImport)
    }
    #expect(try plan(0).next.count == 5)
    #expect(try plan(5).action == "Continue importing")
    #expect(try plan(5).next.first?.title == "Page 6")
    #expect(try plan(6).complete && plan(6).next.isEmpty)
    #expect(try plan(6).imported.first?.id == "p1")
    #expect(try plan(6).gaps == ["Comments stay in Notion."])
}
