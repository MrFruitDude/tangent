import Foundation
import Testing
@testable import TangentKit

/// Pages as the server sends them to Maya (u1): her private page with two levels of sub-pages, a
/// workspace page, a team page, a page Jonas shared with her (view), a project page and an issue page.
@MainActor
private func docsFixture(me: String = "u1", role: String = "member") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role), "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Rita Diaz", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"]],
        "projects": [["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "created_at": "2025-12-01T00:00:00.000Z"]],
        "issues": [["id": "i1", "team_id": "t1", "number": 7, "title": "Crash on launch", "state_id": "s1",
                    "description": "See [Roadmap](tangent://document/d1) for context", "created_at": "2026-01-01T00:00:00.000Z"]],
        "documents": [
            ["id": "d1", "title": "Roadmap", "body": "We ship on Friday.", "creator_id": "u1", "location": "personal", "sort_order": 1,
             "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-05T00:00:00.000Z"],
            ["id": "d2", "title": "Q1 details", "body": "", "creator_id": "u1", "parent_id": "d1", "location": "child", "sort_order": 2,
             "created_at": "2026-01-02T00:00:00.000Z"],
            ["id": "d3", "title": "Week 1", "body": "", "creator_id": "u1", "parent_id": "d2", "location": "child", "sort_order": 3,
             "created_at": "2026-01-03T00:00:00.000Z"],
            ["id": "w1", "title": "Holiday policy", "body": "Ten days. See [Roadmap](tangent://document/d1).", "creator_id": "u2",
             "workspace": true, "location": "workspace", "sort_order": 4, "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-06T00:00:00.000Z"],
            ["id": "t1d", "title": "Team rituals", "body": "", "creator_id": "u3", "team_id": "t1", "location": "team", "sort_order": 5,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "s1d", "title": "Jonas's draft", "body": "Draft text", "creator_id": "u2", "location": "personal", "sort_order": 6,
             "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-07T00:00:00.000Z"],
            ["id": "s1c", "title": "Draft appendix", "body": "", "creator_id": "u2", "parent_id": "s1d", "location": "child", "sort_order": 7,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pd", "title": "Sync spec", "body": "", "creator_id": "u3", "project_id": "p1", "location": "project", "sort_order": 8,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "id", "title": "Crash investigation", "body": "", "creator_id": "u3", "issue_id": "i1", "location": "issue", "sort_order": 9,
             "created_at": "2026-01-01T00:00:00.000Z"],
        ],
        "document_shares": [["id": "sh1", "document_id": "s1d", "user_id": "u1", "access": "view", "creator_id": "u2", "created_at": "2026-01-07T00:00:00.000Z"]],
        "document_subscriptions": [["id": "f1", "document_id": "d1", "user_id": "u1", "created_at": "2026-01-01T00:00:00.000Z"]],
        "comments": [
            ["id": "k1", "document_id": "d1", "user_id": "u2", "body": "Which Friday?", "anchor_quote": "ship on Friday", "anchor_offset": 3,
             "created_at": "2026-01-05T00:00:00.000Z"],
            ["id": "k2", "document_id": "d1", "user_id": "u2", "body": "Done", "resolved_at": "2026-01-06T00:00:00.000Z", "created_at": "2026-01-05T01:00:00.000Z"],
        ],
        "project_links": [["id": "l1", "initiative_id": "in1", "url": "https://example.com/okr", "label": "OKRs", "created_at": "2026-01-01T00:00:00.000Z"],
                          ["id": "l2", "project_id": "p1", "url": "https://example.com/spec", "created_at": "2026-01-01T00:00:00.000Z"]],
        "notifications": [["id": "n1", "user_id": "u1", "actor_id": "u2", "kind": "document_comment", "document_id": "d1", "comment_id": "k1",
                           "data": [:], "created_at": "2026-01-05T00:00:00.000Z"]],
    ], seq: 10)
    return ws
}

@MainActor
struct DocumentsTests {
    @Test func librarySeparatesReadingFromEditsAndKeepsNestedPagesTogether() throws {
        let ws = try docsFixture()
        var calendar = Calendar(identifier: .iso8601)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let now = try #require(Dates.parse("2026-01-20T12:00:00.000Z"))
        let history = ["d3": now, "pd": now.addingTimeInterval(-86400), "removed": now]
        let library = DocumentLibrary(ws, tab: .recent, viewed: history, now: now, calendar: calendar)
        #expect(library.groups.map(\.id) == ["Today", "Yesterday", "This month"])
        #expect(library.groups[0].rows.map(\.id) == ["d1", "d2", "d3"])
        #expect(library.groups[0].rows.map(\.activity) == [.edited, .created, .viewed])
        #expect(library.groups[1].rows.first?.id == "pd")
        #expect(library.groups.flatMap(\.rows).count == ws.documents.count)
        #expect(library.previews.count == 5)
        #expect(library.previews.first?.id == "s1d")
        let folded = DocumentLibrary(ws, tab: .mine, viewed: history, collapsed: ["d2"], now: now, calendar: calendar)
        #expect(folded.groups.first?.count == 3)
        #expect(folded.groups.first?.rows.map(\.id) == ["d1", "d2"])
        #expect(folded.previews.map(\.id) == ["d1", "d3", "d2"])
        #expect(DocumentLibrary(ws, tab: .shared, viewed: history).previews.map(\.id) == ["s1d", "s1c"])
        let project = DocumentLibrary(ws, tab: .recent, viewed: [:]) { $0 == .project("p1") }
        #expect(project.groups.flatMap(\.rows).map(\.id) == ["pd"])
    }

    @Test func readingHistoryUsesLocalCalendarBoundariesAndDoesNotOverrideNewerEdits() throws {
        let ws = try docsFixture()
        var calendar = Calendar(identifier: .iso8601)
        calendar.timeZone = try #require(TimeZone(identifier: "America/Toronto"))
        let now = try #require(Dates.parse("2026-02-05T05:01:00.000Z"))
        let lastWeek = try #require(Dates.parse("2026-01-30T15:00:00.000Z"))
        let history = ["d1": now.addingTimeInterval(-120), "id": lastWeek,
                       "w1": try #require(Dates.parse("2026-01-05T00:00:00.000Z"))]
        let library = DocumentLibrary(ws, tab: .recent, viewed: history, now: now, calendar: calendar)
        #expect(library.groups.first?.id == "Yesterday")
        #expect(library.groups.dropFirst().first?.id == "Last week")
        // A Jan 1 UTC creation still belongs to December in Toronto. It should
        // not share a bucket with the workspace page's January edit.
        let edited = try #require(library.groups.first { $0.rows.contains { $0.id == "w1" } })
        #expect(edited.rows.first { $0.id == "w1" }?.activity == .edited)
        #expect(edited.id != library.groups.last?.id)
        #expect(library.groups.last?.rows.contains { $0.id == "t1d" } == true)
        #expect(library.groups.first?.rows.first?.id == "d1")
    }

    @Test func theDocumentsPageListsMyPagesSharedWithMeAndWorkspace() throws {
        let ws = try docsFixture()
        #expect(ws.documents(in: .mine).map(\.id) == ["d1"])
        #expect(ws.documents(in: .shared).map(\.id) == ["s1d"], "a shared page shows once, its sub-pages nest under it")
        #expect(ws.documents(in: .workspace).map(\.id) == ["w1"])
        #expect(ws.tree(of: "d1").map { "\($0.depth):\($0.document.id)" } == ["0:d1", "1:d2", "2:d3"])
        #expect(ws.documents(at: .project("p1")).map(\.id) == ["pd"])
        #expect(ws.documents(at: .issue("i1")).map(\.id) == ["id"])
        #expect(ws.documents(at: .team("t1")).map(\.id) == ["t1d"])
        #expect(ws.place(ofDocument: "d3") == .personal)
        #expect(ws.ancestors(ofDocument: "d3").map(\.id) == ["d1", "d2"])
        #expect(ws.placeTitle(ws.place(ofDocument: "id")) == "TNG-7")
    }

    @Test func viewSharesReadButNeverEditAndPlacesEditByDefault() throws {
        let ws = try docsFixture()
        #expect(ws.canEditDocument("d3"), "a creator edits her pages")
        #expect(!ws.canEditDocument("s1d") && !ws.canEditDocument("s1c"), "a view share covers sub-pages and never edits")
        #expect(!ws.canShareDocument("s1d"))
        #expect(ws.canEditDocument("t1d") && ws.canEditDocument("w1") && ws.canEditDocument("pd"), "the place's people edit by default")
        ws.setDocumentBody("s1d", "Maya was here")
        #expect(ws.documents["s1d"]?.body == "Draft text", "nothing is sent for a page I may only view")

        let guest = try docsFixture(role: "guest")
        #expect(!guest.canEditDocument("w1"), "guests never get workspace pages by place")
        #expect(guest.canShareDocument("d1"), "guests share their own pages")
        #expect(!guest.placeChoices().contains(.workspace))
    }

    @Test func pagesNestFiveLevelsAndMoveOrDetach() throws {
        let ws = try docsFixture()
        // d1 > d2 > d3: two more levels fit under d3.
        let d4 = try #require(ws.createDocument(title: "Day 1", parentId: "d3"))
        let d5 = try #require(ws.createDocument(title: "Morning", parentId: d4))
        #expect(ws.level(ofDocument: d5) == 5)
        #expect(ws.createDocument(title: "Too deep", parentId: d5) == nil)
        #expect(!ws.canAddSubPage(under: d5))
        // d2 brings three levels below it: it fits under a top page only.
        let candidates = Set(ws.parentCandidates(forDocument: "d2").map(\.id))
        #expect(!candidates.contains("d3") && !candidates.contains(d4) && !candidates.contains("d2"), "never under itself")
        #expect(candidates.contains("w1") && !candidates.contains("d1"), "its current parent is not offered")
        ws.reparentDocument("d2", under: "w1")
        #expect(ws.documents["d2"]?.parentId == "w1")
        #expect(ws.place(ofDocument: d5) == .workspace, "sub-pages live where their top page lives")
        ws.detachDocument("d2")
        #expect(ws.documents["d2"]?.parentId == nil)
        #expect(ws.documents["d2"]?.place == .workspace, "detaching keeps the old top page's place")
        ws.moveDocument("d2", to: .team("t1"))
        #expect(ws.documents["d2"]?.place == .team("t1"))
        let sent = ws.store.outbox().filter { $0.entity == Document.entity }.map { "\($0.kind) \($0.data.keys.sorted().joined(separator: ","))" }
        #expect(sent.contains("update parent_id"))
        #expect(sent.contains("update initiative_id,issue_id,project_id,team_id,workspace"))
    }

    @Test func sharingFollowingAndCommentsOnAPage() throws {
        let ws = try docsFixture()
        #expect(ws.shareCandidates(forDocument: "d1").map(\.id) == ["u2", "u3"])
        let sid = try #require(ws.shareDocument("d1", with: "u3", access: .view))
        #expect(ws.shares(ofDocument: "d1").map(\.userId) == ["u3"])
        ws.setShareAccess(sid, .edit)
        #expect(ws.documentShares[sid]?.access == .edit)
        ws.removeShare(sid)
        #expect(ws.shares(ofDocument: "d1").isEmpty)
        // Leaving a page shared with me.
        ws.removeShare("sh1")
        #expect(ws.documentShares["sh1"] == nil)

        #expect(ws.followsDocument("d1"))
        ws.setFollowingDocument("d1", false)
        #expect(!ws.followsDocument("d1"))
        ws.setFollowingDocument("d1", true, userId: "u3")
        #expect(ws.documentFollowers("d1").map(\.id) == ["u3"])

        #expect(ws.documentThreads("d1").map(\.id) == ["k1"], "resolved threads stay folded away")
        #expect(ws.documentThreads("d1", includeResolved: true).map(\.id) == ["k1", "k2"])
        #expect(ws.resolvedThreadCount(ofDocument: "d1") == 1)
        let anchors = ws.documentAnchors("d1")
        #expect(anchors.first?.range == NSRange(location: 3, length: 14))
        #expect(ws.addDocumentComment("d1", body: "x", quote: "not there") == nil)
        let q = try #require(ws.documentQuote("d1", liveText: nil, range: NSRange(location: 0, length: 7)))
        #expect(q.quote == "We ship" && q.offset == 0)
        let c = try #require(ws.addDocumentComment("d1", body: "Ship it", quote: q.quote, offset: q.offset))
        #expect(ws.comments[c]?.targetField == ["document_id": .string("d1")])
        #expect(ws.comments[c]?.isInline == true)
        #expect(ws.projectSentence(ws.notifications["n1"]!) == "commented on Roadmap")
    }

    @Test func atMentionsOfferPagesAndInsertALink() throws {
        let ws = try docsFixture()
        let docs = Array(ws.documents.values)
        #expect(MarkdownEditing.pages(docs, matching: "road").map(\.id) == ["d1"])
        #expect(MarkdownEditing.pages(docs, matching: "s").first?.id == "pd", "title start first; then most recently edited")
        #expect(MarkdownEditing.pages(docs, matching: "policy").map(\.id) == ["w1"], "a word start inside the title")
        let text = "Read @road"
        let q = try #require(MarkdownEditing.mentionQuery(text, caret: (text as NSString).length))
        let edit = MarkdownEditing.pageReference(text, range: q.range, documentId: "d1", title: "Roadmap [v2]")
        #expect(edit.text == "Read [Roadmap (v2)](tangent://document/d1) ")
        #expect(edit.selection.location == (edit.text as NSString).length)
        #expect(MarkdownEditing.referencedDocumentIds(edit.text + " and [x](tangent://document/w1)") == ["d1", "w1"])
        #expect(Workspace.documentId(fromLink: URL(string: "tangent://document/d1")!) == "d1")
        #expect(Set(ws.references(toDocument: "d1")) == [.issue("i1"), .document("w1")])
        #expect(ws.searchDocuments("policy").map(\.id) == ["w1"])
        #expect(ws.searchDocuments("friday").map(\.id) == ["d1"], "bodies are searched too")
    }

    @Test func initiativesHoldResourceLinks() throws {
        let ws = try docsFixture()
        #expect(ws.links(ofInitiative: "in1").map(\.label) == ["OKRs"])
        #expect(ws.links(ofProject: "p1").map(\.id) == ["l2"])
        let id = ws.addInitiativeLink(initiativeId: "in1", url: "https://example.com/board", label: "Board")
        #expect(ws.projectLinks[id]?.initiativeId == "in1" && ws.projectLinks[id]?.projectId == nil)
    }
}
