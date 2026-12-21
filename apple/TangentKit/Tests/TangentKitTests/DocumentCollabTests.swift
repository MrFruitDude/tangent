import Foundation
import Testing
@testable import TangentKit

/// The server's merge rule (server/src/doc_collab.rs) for the tests: a body write based on
/// `base` merges against this client's own latest submission after `base`, else the body at
/// `base`.
private final class FakeServer {
    var revisions: [(body: String, client: String, submitted: String)] = []
    init(_ body: String) { revisions = [(body, "", body)] }
    var current: (body: String, revision: Int) { (revisions.last!.body, revisions.count - 1) }

    func write(client: String, body: String, base: Int) -> (body: String, revision: Int) {
        let cur = current
        let merged: String
        if base == cur.revision {
            merged = body
        } else {
            let own = revisions.indices.filter { $0 > base && revisions[$0].client == client }.last.map { revisions[$0].submitted }
            merged = TextMerge.merge3(base: own ?? revisions[base].body, ours: cur.body, theirs: body)
        }
        if merged != cur.body { revisions.append((merged, client, body)) }
        return current
    }
}

/// One co-editor: the editor's text, its `DocumentBodySync`, and writes waiting for answers.
private struct Editor {
    let id: String
    var text: String
    var sync: DocumentBodySync
    var inflight: [(String, Int)] = []
}

@MainActor
struct DocumentCollabTests {
    @Test func textMergeMatchesTheServer() {
        #expect(TextMerge.merge3(base: "The fox.", ours: "The quick fox.", theirs: "The fox jumps.") == "The quick fox jumps.")
        #expect(TextMerge.merge3(base: "abcdef", ours: "abXdef", theirs: "abcYef") == "abXYef")
        #expect(TextMerge.merge3(base: "ac", ours: "aXc", theirs: "aYc") == "aXYc", "both typed at one spot: current first")
        #expect(TextMerge.merge3(base: "ac", ours: "aXc", theirs: "aXc") == "aXc", "the same change applies once")
        #expect(TextMerge.merge3(base: "a bcd e", ours: "a e", theirs: "a bZd e") == "a Ze", "typing survives a deletion around it")
        #expect(TextMerge.merge3(base: "héllo", ours: "héllo 👋", theirs: "¡héllo") == "¡héllo 👋")
        #expect(TextMerge.diff(Array("the quick fox"), Array("the quick brown fox")) == [TextMerge.Hunk(a0: 10, a1: 10, b0: 10, b1: 16)])
    }

    @Test func anOpenEditorTakesInACoEditorsChangeWithoutLosingUnsentTyping() {
        var sync = DocumentBodySync(body: "Plan: ship.", revision: 3)
        // I type; the editor saves; the answer comes back unchanged.
        let sent = sync.outgoing("Plan: ship Friday.")
        #expect(sent?.body == "Plan: ship Friday." && sent?.baseRevision == 3)
        #expect(sync.outgoing("Plan: ship Friday.") == nil, "nothing new to send")
        #expect(sync.incoming(body: "Plan: ship Friday.", revision: 4, pending: false, editor: "Plan: ship Friday.") == nil)
        #expect(sync.baseRevision == 4)
        // I keep typing (not sent yet) while a co-editor's change arrives: both stay.
        let merged = sync.incoming(body: "Goal. Plan: ship Friday.", revision: 5, pending: false, editor: "Plan: ship Friday, 10am.")
        #expect(merged == "Goal. Plan: ship Friday, 10am.")
        #expect(sync.baseline == "Goal. Plan: ship Friday.")
        #expect(sync.outgoing(merged!)?.baseRevision == 5)
        // Rows that arrive while my own write is in flight, or stale ones, are left alone.
        #expect(sync.incoming(body: "Other", revision: 6, pending: true, editor: merged!) == nil)
        #expect(sync.incoming(body: "Old", revision: 2, pending: false, editor: merged!) == nil)
    }

    @Test func twoEditorsTypingInterleavedConverge() {
        for seed in UInt64(1)...25 {
            let start = "Intro. Middle. End."
            let server = FakeServer(start)
            var rng = seed &* 6364136223846793005 &+ 1442695040888963407
            func next(_ n: Int) -> Int {
                rng = rng &* 6364136223846793005 &+ 1442695040888963407
                return Int((rng >> 33) % UInt64(max(n, 1)))
            }
            var editors = [Editor(id: "a", text: start, sync: DocumentBodySync(body: start, revision: 0)),
                           Editor(id: "b", text: start, sync: DocumentBodySync(body: start, revision: 0))]
            var tokens: [String] = []
            func takeAnswer(_ e: inout Editor) {
                guard !e.inflight.isEmpty else { return }
                let (body, rev) = e.inflight.removeFirst()
                if let t = e.sync.incoming(body: body, revision: rev, pending: !e.inflight.isEmpty, editor: e.text) { e.text = t }
            }
            func send(_ e: inout Editor) {
                if let out = e.sync.outgoing(e.text) {
                    let r = server.write(client: e.id, body: out.body, base: out.baseRevision)
                    e.inflight.append((r.body, r.revision))
                }
            }
            for step in 0..<120 {
                let k = next(2)
                var e = editors[k]
                switch next(5) {
                case 0, 1:
                    let chars = Array(e.text)
                    let spots = (0...chars.count).filter { $0 == 0 || $0 == chars.count || chars[$0 - 1] == " " || chars[$0] == " " }
                    let at = spots[next(spots.count)]
                    let token = "<\(e.id)\(step)>"
                    e.text = String(chars[..<at]) + token + String(chars[at...])
                    tokens.append(token)
                case 2:
                    let dots = e.text.indices.filter { e.text[$0] == "." }
                    if !dots.isEmpty { e.text.remove(at: dots[next(dots.count)]) }
                case 3: send(&e)
                default:
                    if !e.inflight.isEmpty { takeAnswer(&e) } else {
                        let cur = server.current
                        if let t = e.sync.incoming(body: cur.body, revision: cur.revision, pending: false, editor: e.text) { e.text = t }
                    }
                }
                editors[k] = e
            }
            for _ in 0..<6 {
                for k in editors.indices {
                    var e = editors[k]
                    while !e.inflight.isEmpty { takeAnswer(&e) }
                    send(&e)
                    while !e.inflight.isEmpty { takeAnswer(&e) }
                    editors[k] = e
                }
                for k in editors.indices {
                    let cur = server.current
                    if let t = editors[k].sync.incoming(body: cur.body, revision: cur.revision, pending: false, editor: editors[k].text) { editors[k].text = t }
                }
            }
            let final = server.current.body
            for e in editors { #expect(e.text == final, "seed \(seed): editor \(e.id) did not converge") }
            for t in tokens { #expect(final.components(separatedBy: t).count == 2, "seed \(seed): \(t) once in \(final)") }
        }
    }

    @Test func saveSendsTheBaseRevisionAndRollbackIsAWrite() throws {
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.meId = "u1"
        ws.replaceAll(entities: [
            "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
            "documents": [["id": "d1", "title": "Spec", "body": "v1", "revision": 4, "creator_id": "u1", "location": "personal",
                           "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"]],
        ], seq: 10)
        #expect(ws.documents["d1"]?.revision == 4)
        #expect(!ws.hasPendingBody("d1"))
        ws.saveDocumentBody("d1", "v2", baseRevision: 4)
        let m = try #require(ws.store.outbox().last)
        #expect(m.data["body"]?.string == "v2" && m.data["base_revision"]?.int == 4)
        #expect(ws.hasPendingBody("d1"))
        #expect(ws.documents["d1"]?.body == "v2", "the edit shows at once")
        // The server's answer: merged with a co-editor's change.
        ws.store.removeFromOutbox([m.mutation_id])
        ws.apply(ops: [Op(seq: 11, entity: "documents", id: "d1", kind: "upsert", data: [
            "id": "d1", "title": "Spec", "body": "Intro v2", "revision": 6, "creator_id": "u1", "location": "personal",
            "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-02T00:00:00.000Z"])])
        #expect(ws.documents["d1"]?.body == "Intro v2" && ws.documents["d1"]?.revision == 6)
        // Roll back to revision 2 (from the history list).
        ws.restoreDocumentRevision("d1", DocumentRevision(revision: 2, at: "2026-01-01T00:00:00.000Z", actorId: "u1", actorKind: .person, body: "v0"))
        let r = try #require(ws.store.outbox().last)
        #expect(r.data["restore_revision"]?.int == 2 && r.data["body"] == nil)
        #expect(ws.documents["d1"]?.body == "v0")
    }

    @Test func revisionsAndAuthorshipDecodeFromTheServer() throws {
        let json = #"{"revisions":[{"revision":6,"at":"2026-01-02T00:00:00.000Z","actor_id":"u2","actor_kind":"agent","body":"x","restored_from":null,"first_revision":5,"current":true}]}"#
        struct List: Decodable { var revisions: [DocumentRevision] }
        let list = try JSONDecoder().decode(List.self, from: Data(json.utf8)).revisions
        #expect(list[0].actorKind == .agent && list[0].firstRevision == 5 && list[0].current)
        let a = try JSONDecoder().decode(DocumentAuthorship.self, from: Data(#"{"revision":3,"spans":[{"start":0,"length":5,"actor_id":"u1","actor_kind":"person"},{"start":5,"length":9,"actor_id":"u2","actor_kind":"person"},{"start":14,"length":2,"actor_id":"u1","actor_kind":"person"}]}"#.utf8))
        #expect(a.spans[1].range == NSRange(location: 5, length: 9))
        #expect(a.writers.map(\.actorId) == ["u2", "u1"] && a.writers.map(\.length) == [9, 7])
    }

    @Test func headingsGetUniqueAnchorsAndLinks() {
        let md = "# Release plan\nIntro\n## Rollback & recovery\n```\n# not a heading\n```\n## Rollback & recovery\n### Q&A: día 2\n#nospace"
        let h = DocumentOutline.headings(in: md)
        #expect(h.map(\.slug) == ["release-plan", "rollback-recovery", "rollback-recovery-2", "q-a-día-2"])
        #expect(h.map(\.level) == [1, 2, 2, 3])
        #expect((md as NSString).substring(with: h[1].range) == "## Rollback & recovery")
        let link = DocumentOutline.link(document: "d1", heading: h[1])
        #expect(link == "tangent://document/d1#rollback-recovery")
        let url = URL(string: link)!
        #expect(Workspace.documentId(fromLink: url) == "d1" && url.fragment == "rollback-recovery")
        #expect(DocumentOutline.heading("rollback-recovery-2", in: md)?.range == h[2].range)
        #expect(DocumentOutline.heading("Release Plan", in: md)?.slug == "release-plan")
    }

    @Test func printLayoutSplitsWideTablesAndTurnsCommentsIntoEndnotes() {
        let md = """
        # Budget
        We ship on Friday after review.

        | Team | Jan | Feb | Mar | Apr | May | Jun |
        |---|---|---|---|---|---|---|
        | Core | 1 | 2 | 3 | 4 | 5 | 6 |

        - Hire
        - [x] Plan
        """
        let ns = md as NSString
        let quote = ns.range(of: "ship on Friday")
        let d = Date(timeIntervalSince1970: 0)
        let p = PrintableDocument.layout(title: "Budget", markdown: md, notes: [
            (nil, .init(number: 0, quote: nil, author: "Rita", date: d.addingTimeInterval(10), body: "Looks good", replies: [], resolved: true)),
            (quote, .init(number: 0, quote: "ship on Friday", author: "Jonas", date: d.addingTimeInterval(20), body: "Which Friday?", replies: [(author: "Maya", body: "The 12th")], resolved: false)),
        ])
        #expect(p.endnotes.map(\.number) == [1, 2])
        #expect(p.endnotes[0].author == "Jonas" && p.endnotes[0].replies.first?.body == "The 12th", "inline threads first, in reading order")
        #expect(p.blocks.first == .heading(level: 1, text: "Budget"))
        #expect(p.blocks[1] == .paragraph("We ship on Friday¹ after review."))
        #expect(p.blocks[2] == .table(header: ["Team", "Jan", "Feb", "Mar", "Apr"], rows: [["Core", "1", "2", "3", "4"]], part: 1, parts: 2))
        #expect(p.blocks[3] == .table(header: ["Team", "May", "Jun"], rows: [["Core", "5", "6"]], part: 2, parts: 2))
        #expect(p.blocks[4] == .bullet("• Hire", depth: 0) && p.blocks[5] == .bullet("☑︎ Plan", depth: 0))
        #expect(PrintableDocument.marker(12) == "¹²")
    }
}
