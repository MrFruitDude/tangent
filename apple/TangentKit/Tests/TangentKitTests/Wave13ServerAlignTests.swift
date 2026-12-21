import Foundation
import Testing
@testable import TangentKit

// Wave 13: the client follows the server's wave 13 fixes (fb6d38e). Diff rows come from the
// server's `rows` (commentable, line, side) with the local parser only as a fallback; reaction
// chips take a reaction back with `DELETE …/reactions`; a refused reviewer request shows the
// server's message; agent sessions read `unresponsive_at` and the two kinds of `stale`.

/// Answers requests for one test, by host, and keeps what was sent.
final class StubServer: URLProtocol, @unchecked Sendable {
    struct Sent: Equatable { var method: String; var path: String; var body: [String: AnyHashable] }
    struct Answer { var status: Int; var body: String }
    private static let lock = NSLock()
    nonisolated(unsafe) private static var answers: [String: [Answer]] = [:]
    nonisolated(unsafe) private static var sent: [String: [Sent]] = [:]

    /// A session whose requests to `host` get `answers`, in order (the last one repeats).
    static func session(host: String, _ list: [Answer]) -> URLSession {
        lock.withLock { answers[host] = list; sent[host] = [] }
        let cfg = URLSessionConfiguration.ephemeral
        cfg.protocolClasses = [StubServer.self]
        return URLSession(configuration: cfg)
    }

    static func requests(_ host: String) -> [Sent] { lock.withLock { sent[host] ?? [] } }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let host = request.url?.host ?? ""
        var data = request.httpBody ?? Data()
        if data.isEmpty, let s = request.httpBodyStream {
            s.open(); defer { s.close() }
            var buf = [UInt8](repeating: 0, count: 4096)
            while s.hasBytesAvailable { let n = s.read(&buf, maxLength: buf.count); if n <= 0 { break }; data.append(buf, count: n) }
        }
        let body = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]).mapValues { v -> AnyHashable in
            if let h = v as? AnyHashable { return h }
            return AnyHashable(String(describing: v))
        }
        let answer: Answer = Self.lock.withLock {
            Self.sent[host, default: []].append(Sent(method: request.httpMethod ?? "GET", path: request.url?.path ?? "", body: body))
            var list = Self.answers[host] ?? []
            let a = list.first ?? Answer(status: 500, body: "{}")
            if list.count > 1 { list.removeFirst(); Self.answers[host] = list }
            return a
        }
        let r = HTTPURLResponse(url: request.url!, statusCode: answer.status, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: r, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(answer.body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

private func config(_ host: String) -> ServerConfig { ServerConfig(url: URL(string: "http://\(host)")!, token: "t") }

// MARK: Diff rows

/// The Changes tab takes commentable, line and side from the server's `rows`, not from its own
/// parse; header rows never open a comment box; the parser is only the fallback.
@Test func diffRowsComeFromTheServer() async throws {
    // The server's rows disagree with what the local parser would say: "+not really added"
    // sits in a header (the server knows the hunk ended), and the context line's anchor is the
    // server's, on the LEFT.
    let answer = #"""
    {"diff": "diff --git a/a.swift b/a.swift\nindex 1..2 100644\n--- a/a.swift\n+++ b/a.swift\n@@ -1,1 +1,2 @@\n let a = 1\n+let b = 2\n+not really added",
     "rows": [
      {"kind": "file", "text": "diff --git a/a.swift b/a.swift", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null},
      {"kind": "header", "text": "index 1..2 100644", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null},
      {"kind": "header", "text": "rename from old.swift", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null},
      {"kind": "hunk", "text": "@@ -1,1 +1,2 @@", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null},
      {"kind": "context", "text": " let a = 1", "path": "a.swift", "old_line": 1, "new_line": 1, "commentable": true, "line": 1, "side": "LEFT"},
      {"kind": "added", "text": "+let b = 2", "path": "a.swift", "old_line": null, "new_line": 2, "commentable": true, "line": 2, "side": "RIGHT"},
      {"kind": "header", "text": "+not really added", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null},
      {"kind": "note", "text": "\\ No newline at end of file", "path": "a.swift", "old_line": null, "new_line": null, "commentable": false, "line": null, "side": null}
     ]}
    """#
    let s = StubServer.session(host: "diff.test", [.init(status: 200, body: answer)])
    let rows = try await GitHubAppState.diffRows(config("diff.test"), repo: "o/r", number: 7, session: s)
    #expect(StubServer.requests("diff.test").first?.path == "/api/github/code/diff")
    let fake = rows.first { $0.text == "+not really added" }
    #expect(fake?.commentable == false)  // failed before: the parser read it as an added line, commentable on RIGHT 3
    #expect(fake?.anchor == nil)
    #expect(rows.first { $0.text == " let a = 1" }?.anchor?.side == "LEFT")  // failed before: the parser anchored it on RIGHT
    #expect(rows.first { $0.text == "+let b = 2" }?.anchor?.line == 2)
    #expect(rows.first { $0.text == "rename from old.swift" }?.kind == .meta)
    #expect(rows.filter { $0.kind == .meta || $0.kind == .file || $0.kind == .hunk }.allSatisfy { !$0.commentable })
    #expect(!rows.contains { $0.text.hasPrefix("index ") || $0.text.hasPrefix("\\") }, "index lines and notes stay hidden, as before")
    #expect(rows.first?.kind == .file && rows.first?.text == "a.swift", "file rows show the path")
    #expect(Set(rows.map(\.id)).count == rows.count)

    // Without `rows` (an older server), the parser still works.
    let old = StubServer.session(host: "diff-old.test", [.init(status: 200, body: #"{"diff": "diff --git a/a b/a\n@@ -1,1 +1,1 @@\n-x\n+y"}"#)])
    let parsed = try await GitHubAppState.diffRows(config("diff-old.test"), repo: "o/r", number: 7, session: old)
    #expect(parsed.map(\.kind) == [.file, .hunk, .removed, .added])
    #expect(parsed.last?.anchor?.line == 1 && parsed.last?.anchor?.side == "RIGHT")
}

// MARK: Reactions

/// A tap on my reaction takes it back with `DELETE …/reactions`: by the reaction's id when this
/// window added it, else by content; the answer says whether anything was removed.
@Test func reactionChipsToggleOffWithDelete() async throws {
    let ref = PRRef(repo: "o/r", number: 7)
    let s = StubServer.session(host: "react.test", [
        .init(status: 201, body: #"{"id": 991, "content": "heart", "comment_id": 301}"#),
        .init(status: 200, body: #"{"removed": true, "id": 991, "comment_id": 301, "content": "heart"}"#),
        .init(status: 200, body: #"{"removed": false, "comment_id": 302, "content": "+1"}"#),
    ])
    let c = config("react.test")
    let added = try await PRActions.toggleReaction(c, ref, commentId: 301, kind: "comment", content: "heart", mine: [], session: s)
    #expect(added.action == .add && added.reactionId == 991)  // failed before: the reaction's id was dropped
    let removed = try await PRActions.toggleReaction(c, ref, commentId: 301, kind: "comment", content: "heart", mine: ["heart"], reactionIds: ["heart": 991], session: s)
    #expect(removed.action == .remove && removed.removed == true)
    let none = try await PRActions.toggleReaction(c, ref, commentId: 302, kind: "review_comment", content: "+1", mine: ["+1"], session: s)
    #expect(none.action == .remove && none.removed == false, "I had none: nothing to take back")
    let sent = StubServer.requests("react.test")
    #expect(sent.map(\.method) == ["POST", "DELETE", "DELETE"])
    #expect(sent.allSatisfy { $0.path == "/api/github/pr/o/r/7/reactions" })
    #expect(sent[1].body == ["comment_id": 301, "kind": "comment", "reaction_id": 991])  // failed before: sent content, not the id this window got
    #expect(sent[2].body == ["comment_id": 302, "kind": "review_comment", "content": "+1"])
}

// MARK: Reviewers

/// A refused reviewer request shows the server's own message (where to connect GitHub, or that
/// write access is needed); a granted one says whose account asked.
@Test func reviewerRequestShowsTheServersAnswer() async throws {
    let connect = "Connect your GitHub account (Settings › Account › Connected accounts) to request reviewers as yourself."
    let s = StubServer.session(host: "reviewers.test", [
        .init(status: 403, body: #"{"error": {"message": "\#(connect)"}}"#),
        .init(status: 200, body: #"{"pull_request": "pr1", "requested": ["kim"], "as": "ada"}"#),
    ])
    let c = config("reviewers.test")
    do {
        try await ReviewsAPI.request(c, pullRequest: "pr1", logins: ["kim"], session: s)
        Issue.record("a 403 should throw")
    } catch {
        #expect(ReviewsAPI.failureNotice(error) == connect)  // failed before: the Mac showed "GitHub refused: " in front of it
        #expect((error as? Membership.Failure)?.status == 403)
    }
    let ok = try await ReviewsAPI.request(c, pullRequest: "pr1", logins: ["kim"], session: s)
    #expect(ok.requested == ["kim"] && ok.as == "ada")
    #expect(ReviewsAPI.requestedNotice(ok) == "Asked kim for review as @ada.")
    #expect(StubServer.requests("reviewers.test").last?.body == ["logins": ["kim"]])
    #expect(ReviewsAPI.failureNotice(URLError(.timedOut)).hasPrefix("Couldn't ask for a review"))
}

// MARK: Agent sessions

private func session(_ fields: Row) -> AgentSession {
    var r: Row = ["id": "s1", "app_user_id": "agent", "issue_id": "i1", "created_at": "2026-12-09T10:00:00.000Z"]
    for (k, v) in fields { r[k] = v }
    return AgentSession(row: r)!
}

/// `unresponsive_at` reads "Not responding" on a session waiting on its agent (pending or
/// stopping); `stale` without `ended_at` is waiting and can still be prompted; `stale` with
/// `ended_at` is over.
@Test func sessionStatesFollowTheServersTiming() {
    let at: JSON = "2026-12-09T10:00:10.000Z"
    #expect(session(["status": "stopping", "unresponsive_at": at]).status == .unresponsive)  // failed before: only pending and active were read
    #expect(session(["status": "pending", "unresponsive_at": at]).unresponsiveAt != nil)
    #expect(session(["status": "pending"]).status == .pending, "cleared by the next activity")
    #expect(session(["status": "complete", "unresponsive_at": at]).status == .complete, "an ended session stays ended")

    let resting = session(["status": "stale"])
    #expect(!resting.isEnded)  // failed before: every stale session was ended
    #expect(AgentSessionRules.canPrompt(resting))
    #expect(AgentSessionRules.statusText(resting, []) == "Waiting · reply to resume")  // failed before: "Stopped responding"

    let over = session(["status": "stale", "ended_at": "2026-12-09T11:00:00.000Z"])
    #expect(over.isEnded)
    #expect(!AgentSessionRules.canPrompt(over))  // failed before: the reply box stayed on a session the server won't prompt
    #expect(AgentSessionRules.statusText(over, []) == "Ended")
    let ending = AgentActivity(row: ["id": "a1", "session_id": "s1", "type": "error", "body": "Codex can no longer work in this team, so it stopped working on this session.", "created_at": "2026-12-09T11:00:00.000Z"])!
    #expect(AgentSessionRules.statusText(over, [ending]).hasPrefix("Codex can no longer work in this team"))

    #expect(AgentSessionRules.canPrompt(session(["status": "complete"])), "a finished session takes a follow-up")
    #expect(!AgentSessionRules.canPrompt(session(["status": "active", "dismissed_at": "2026-12-09T10:05:00.000Z"])))
    #expect(AgentSessionRules.canStop(session(["status": "pending", "unresponsive_at": at])))
    #expect(!AgentSessionRules.canStop(resting), "nothing is running to stop")
}
