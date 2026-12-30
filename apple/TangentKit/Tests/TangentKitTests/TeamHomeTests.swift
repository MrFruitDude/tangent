import Foundation
import Testing
@testable import TangentKit

/// A team home and the workspace home as the server sends them to Maya (u1, a member of TNG):
/// pinned pages and links, sections, cycle pages and links.
@MainActor
private func homeFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true],
                  ["id": "u3", "name": "Rita Diaz", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "cycles_enabled": true]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1", "created_at": "2026-01-01T00:00:00.000Z"],
                         ["id": "tm2", "team_id": "t1", "user_id": "u3", "role": "owner", "created_at": "2026-01-02T00:00:00.000Z"]],
        "cycles": [["id": "c1", "team_id": "t1", "number": 1, "starts_at": "2026-01-05T00:00:00.000Z", "ends_at": "2026-01-19T00:00:00.000Z"],
                   ["id": "c2", "team_id": "t1", "number": 2, "starts_at": "2026-01-19T00:00:00.000Z", "ends_at": "2026-02-02T00:00:00.000Z"]],
        "projects": [["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "created_at": "2025-12-01T00:00:00.000Z"]],
        "documents": [
            ["id": "rb", "title": "On-call runbook", "body": "", "creator_id": "u3", "team_id": "t1", "location": "team", "sort_order": 1,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "pl", "title": "Cycle 1 plan", "body": "", "creator_id": "u1", "team_id": "t1", "cycle_id": "c1", "location": "team", "sort_order": 2,
             "created_at": "2026-01-02T00:00:00.000Z"],
            ["id": "re", "title": "Retro", "body": "", "creator_id": "u1", "team_id": "t1", "cycle_id": "c2", "location": "team", "sort_order": 3,
             "created_at": "2026-01-03T00:00:00.000Z"],
            ["id": "pd", "title": "Sync spec", "body": "", "creator_id": "u3", "project_id": "p1", "location": "project", "sort_order": 4,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "w1", "title": "Holiday policy", "body": "", "creator_id": "u2", "workspace": true, "location": "workspace", "sort_order": 5,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "mine", "title": "Scratch", "body": "", "creator_id": "u1", "location": "personal", "sort_order": 6,
             "created_at": "2026-01-01T00:00:00.000Z"],
        ],
        "home_sections": [["id": "s1", "name": "Onboarding", "sort_order": 1, "created_at": "2026-01-01T00:00:00.000Z"],
                          ["id": "s2", "name": "Policies", "sort_order": 2, "created_at": "2026-01-01T00:00:00.000Z"]],
        "home_resources": [
            ["id": "r1", "team_id": "t1", "document_id": "rb", "pinned": true, "pin_order": 2, "sort_order": 1, "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "r2", "team_id": "t1", "url": "https://figma.example.com/f", "label": "Design file", "pinned": true, "pin_order": 1, "sort_order": 2,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "r3", "team_id": "t1", "url": "https://grafana.example.com", "label": "Dashboards", "pinned": false, "sort_order": 3,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "r4", "team_id": "t1", "cycle_id": "c1", "url": "https://board.example.com", "label": "Sprint board", "sort_order": 1,
             "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "w-1", "document_id": "w1", "section_id": "s2", "pinned": true, "pin_order": 1, "sort_order": 1, "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "w-2", "url": "https://handbook.example.com", "label": "Handbook", "section_id": "s1", "sort_order": 2, "created_at": "2026-01-01T00:00:00.000Z"],
            ["id": "w-3", "url": "https://status.example.com", "label": "Status", "sort_order": 3, "created_at": "2026-01-01T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor
struct TeamHomeTests {
    @Test func aTeamHomeListsPinsInOrderThenItsOtherResources() throws {
        let ws = try homeFixture()
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r2", "r1"], "pins in pin order")
        #expect(ws.homeResources(home: .team("t1")).map(\.id) == ["r1", "r2", "r3"], "a cycle's links are not on the team home")
        #expect(ws.homeResources(home: .cycle("c1")).map(\.id) == ["r4"])
        #expect(ws.homeTitle(ws.homeResources["r1"]!) == "On-call runbook", "a page shows its live title")
        #expect(ws.homeTitle(ws.homeResources["r2"]!) == "Design file")
        // The workspace home: sections in order, then what is in no section.
        #expect(ws.homeSections(home: .workspace).map(\.id) == ["s1", "s2"])
        #expect(ws.resources(home: .workspace, section: "s1").map(\.id) == ["w-2"])
        #expect(ws.resources(home: .workspace, section: nil).map(\.id) == ["w-3"])
        #expect(ws.pinnedResources(home: .workspace).map(\.id) == ["w-1"])
    }

    @Test func pinningGoesLastAndMovingAPinLandsBetweenItsNeighbours() throws {
        let ws = try homeFixture()
        ws.setHomePinned("r3", true)
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r2", "r1", "r3"])
        #expect(ws.homeResources["r3"]?.pinOrder == 3)
        ws.movePin("r3", to: 0)
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r3", "r2", "r1"])
        ws.movePin("r3", to: 2)
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r2", "r1", "r3"])
        ws.movePin("r2", to: 1)
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r1", "r2", "r3"])
        ws.setHomePinned("r2", false)
        #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["r1", "r3"])
        #expect(ws.homeResources["r2"]?.pinOrder == nil)
    }

    @Test func aHomeOffersOnlyItsOwnPagesAndAddsLinksAndSections() throws {
        let ws = try homeFixture()
        // The team's pages, its projects' and the workspace's, minus those already on it.
        #expect(Set(ws.homeDocumentCandidates(home: .team("t1")).map(\.id)) == ["pl", "re", "pd", "w1"])
        #expect(Set(ws.homeDocumentCandidates(home: .workspace).map(\.id)) == ["rb", "pl", "re", "pd"], "what every member can open; the policy is already there")
        let id = ws.addHomeLink(home: .team("t1"), url: "https://wiki.example.com", label: "Wiki", pinned: true)
        #expect(ws.homeResources[id]?.teamId == "t1")
        #expect(ws.pinnedResources(home: .team("t1")).last?.id == id)
        let doc = ws.addHomeDocument(home: .team("t1"), documentId: "pd")
        #expect(doc != nil && ws.homeResources[doc!]?.documentId == "pd")
        #expect(ws.addHomeDocument(home: .team("t1"), documentId: "mine") == nil, "a private page never goes on a home")
        let sec = ws.addHomeSection(home: .workspace, name: "Teams")
        #expect(ws.homeSections(home: .workspace).map(\.id) == ["s1", "s2", sec])
        ws.moveHomeResource("w-3", toSection: sec)
        #expect(ws.resources(home: .workspace, section: sec).map(\.id) == ["w-3"])
    }

    @Test func teamMembersAndTeamDocumentsGroupedByCycle() throws {
        let ws = try homeFixture()
        #expect(ws.homeMembers(team: "t1").map(\.id) == ["u1", "u3"])
        #expect(ws.teamDocuments("t1").map(\.id) == ["rb", "pl", "re"])
        let groups = ws.teamDocumentGroups("t1", byCycle: true)
        #expect(groups.map(\.title) == ["Cycle 2", "Cycle 1", "No cycle"])
        #expect(groups.map { $0.documents.map(\.id) } == [["re"], ["pl"], ["rb"]])
        #expect(ws.teamDocumentGroups("t1", byCycle: false).map(\.documents.count) == [3])
        #expect(ws.documents(ofCycle: "c1").map(\.id) == ["pl"])
        ws.setDocumentCycle("rb", cycleId: "c2")
        #expect(ws.documents(ofCycle: "c2").map(\.id).sorted() == ["rb", "re"])
        let link = ws.addCycleLink(cycleId: "c2", url: "https://notes.example.com", label: "Notes")
        #expect(ws.homeResources[link]?.cycleId == "c2" && ws.homeResources[link]?.teamId == "t1")
    }

    @Test func doubleBracketsSearchPagesAndOfferANewOne() throws {
        let ws = try homeFixture()
        let text = "See [[Run"
        let q = MarkdownEditing.pageLinkQuery(text, caret: (text as NSString).length)
        #expect(q?.query == "Run" && q?.range == NSRange(location: 4, length: 5))
        #expect(MarkdownEditing.pageLinkQuery("See [Run", caret: 8) == nil)
        #expect(MarkdownEditing.pageLinkQuery("[[done]] more", caret: 13) == nil, "closed brackets end the search")
        #expect(MarkdownEditing.pageLinkQuery("[[a\nb", caret: 5) == nil)
        #expect(MarkdownEditing.pageLinkQuery("[[", caret: 2)?.query == "")
        let found = MarkdownEditing.pages(Array(ws.documents.values), matching: q!.query)
        #expect(found.map(\.id) == ["rb"])
        let edit = MarkdownEditing.pageReference(text, range: q!.range, documentId: "rb", title: "On-call runbook")
        #expect(edit.text == "See [On-call runbook](tangent://document/rb) ")
        // A new page from the brackets lives with the page being edited (or private elsewhere).
        let new = ws.createLinkedPage(title: "Incident template", near: "rb")
        #expect(new.flatMap { ws.documents[$0]?.place } == .team("t1"))
        let loose = ws.createLinkedPage(title: "Loose", near: nil)
        #expect(loose.flatMap { ws.documents[$0]?.place } == .personal)
    }

    @Test func aPageAddedToAProjectReadsAsAProjectAlert() throws {
        let ws = try homeFixture()
        ws.apply(ops: [Op(seq: 11, entity: "notifications", id: "n1", kind: "upsert", data: [
            "id": "n1", "user_id": "u1", "actor_id": "u3", "kind": "project_document", "project_id": "p1", "document_id": "pd",
            "data": [:], "created_at": "2026-01-05T00:00:00.000Z"])])
        let n = try #require(ws.notifications["n1"])
        #expect(n.kind == .projectDocument)
        #expect(n.kind.title == "Page added to a project")
        #expect(ws.projectSentence(n) == "added Sync spec to Sync engine")
    }
}
