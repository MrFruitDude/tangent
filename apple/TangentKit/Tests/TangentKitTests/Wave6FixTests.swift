import Foundation
import Testing
@testable import TangentKit

// Client defects wave 6's verifiers found.
// Each test names the defect it covers.

@MainActor
private func fixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let empty: JSON = ["match": "all", "conditions": []]
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true], ["id": "u2", "name": "Jonas Weber", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 2],
                  ["id": "t2", "key": "MOB", "name": "Mobile", "issue_seq": 0],
                  ["id": "t3", "key": "OPS", "name": "Ops", "private": true],
                  ["id": "t4", "key": "OLD", "name": "Old", "deleted_at": "2026-12-01T00:00:00.000Z"]],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "projects": [
            ["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "sort_order": 3],
            ["id": "p2", "name": "Secret", "status": "started", "team_ids": ["t1", "t3"], "sort_order": 2],
            ["id": "p3", "name": "Gone", "status": "started", "team_ids": ["t1"], "sort_order": 1, "deleted_at": "2026-12-02T00:00:00.000Z"],
        ],
        "initiatives": [["id": "i1", "name": "Ship native apps", "status": "active", "owner_id": "u1", "sort_order": 1]],
        "issues": [
            ["id": "a", "team_id": "t1", "number": 1, "title": "Alpha", "state_id": "s-todo", "description": "Hello world, again", "sort_order": 1],
        ],
        "views": [
            ["id": "tab-a", "name": "Bugs", "team_id": "t1", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues", "pinned": true, "sort_order": 1],
            ["id": "m1", "name": "Mobile one", "team_id": "t2", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues", "pinned": true, "sort_order": 1],
            ["id": "m2", "name": "Mobile two", "team_id": "t2", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues", "pinned": true, "sort_order": 4],
            ["id": "ptab", "name": "Sync bugs", "project_id": "p1", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues", "sort_order": 2],
            ["id": "everyone", "name": "Everything", "shared": true, "owner_id": "u2", "filters": empty, "display": [:]],
            ["id": "mine", "name": "Scratch", "shared": false, "owner_id": "u1", "filters": empty, "display": [:]],
            ["id": "ops", "name": "Ops board", "team_id": "t3", "shared": true, "owner_id": "u1", "filters": empty, "display": [:]],
            ["id": "secret-tab", "name": "Secret tab", "project_id": "p2", "shared": true, "owner_id": "u1", "filters": empty, "display": [:], "kind": "issues"],
        ],
        "favorites": [],
    ], seq: 1)
    return ws
}

// MARK: 1. Favorites folder prompt (KEY / NAV-01)

@MainActor
@Test func folderPromptCreatesWithNoFavoritesKeepsABlankNameOpenAndFilesTheFavorite() throws {
    let ws = try fixture()
    #expect(ws.favoriteTree.isEmpty, "no favorites yet")
    var prompt = FavoriteFolderPrompt(folderId: nil, name: "   ")
    #expect(prompt.title == "New favorites folder" && prompt.action == "Create" && !prompt.canCommit)
    #expect(ws.commitFolderPrompt(prompt) == nil, "a blank name creates nothing")
    #expect(ws.pendingCount == 0)
    prompt.name = " Planning "
    let folder = try #require(ws.commitFolderPrompt(prompt), "a folder can be created with no favorites at all")
    #expect(ws.favoriteTree.map { $0.favorite.name } == ["Planning"])
    // Rename, and a new folder that files a favorite into itself.
    #expect(ws.commitFolderPrompt(FavoriteFolderPrompt(folderId: folder, name: "Plans")) == folder)
    #expect(ws.favorites[folder]?.name == "Plans")
    ws.toggleFavorite(.project, "p1")
    let star = try #require(ws.myFavorites.first { $0.kind == .project })
    let second = try #require(ws.commitFolderPrompt(FavoriteFolderPrompt(folderId: nil, name: "Work", filing: star.id)))
    #expect(ws.favoriteTree.first { $0.id == second }?.children.map(\.id) == [star.id])
}

// MARK: 2. Each reply box is its own editor (ISS-24, ISS-29)

@MainActor
@Test func replyEditorsHaveOneNamePerThreadSoThePaperclipFindsItsOwn() throws {
    final class Editor {}
    let registry = EditorRegistry<Editor>()
    let first = Editor(), second = Editor()
    registry.register(first, as: EditorNames.reply("c1"))
    registry.register(second, as: EditorNames.reply("c2"))
    // Thread c1's paperclip, drop and ⌘⇧A attach to c1's box, not to the box opened last.
    #expect(registry.editor(EditorNames.reply("c1")) === first)
    #expect(registry.editor(EditorNames.reply("c2")) === second)
    #expect(EditorNames.reply("c1") != EditorNames.reply("c2"))
    // A box that goes away leaves its name; it never removes a newer box under the same name.
    let reopened = Editor()
    registry.register(reopened, as: EditorNames.reply("c1"))
    registry.unregister(first, as: EditorNames.reply("c1"))
    #expect(registry.editor(EditorNames.reply("c1")) === reopened)
    registry.unregister(reopened, as: EditorNames.reply("c1"))
    #expect(registry.editor(EditorNames.reply("c1")) == nil)
}

// MARK: 3. Inline comment quote with unsaved edits (ISS-33)

@MainActor
@Test func inlineQuoteComesFromTheLiveTextAndSavesItFirst() throws {
    let ws = try fixture()
    // The editor holds unsaved text; the selection ("brave") refers to it.
    let live = "Hello brave world, again"
    let range = (live as NSString).range(of: "brave")
    let q = try #require(ws.inlineQuote(issueId: "a", liveText: live, range: range))
    #expect(q.quote == "brave" && q.offset == 6)
    #expect(ws.issues["a"]?.description == live, "the edits are saved before the quote is taken")
    #expect(ws.addInlineComment(issueId: "a", body: "Why brave?", quote: q.quote, offset: q.offset) != nil)
    // No live text (the editor is gone): the saved description, as before.
    let saved = try #require(ws.inlineQuote(issueId: "a", liveText: nil, range: NSRange(location: 0, length: 5)))
    #expect(saved.quote == "Hello")
    #expect(ws.inlineQuote(issueId: "a", liveText: live, range: NSRange(location: 6, length: 0)) == nil)
    #expect(ws.inlineQuote(issueId: "a", liveText: live, range: NSRange(location: 20, length: 30)) == nil)
}

// MARK: 4. My issues › Activity refreshes (ISS-43)

@Test func myActivityRefreshesOnEveryReturnAndOnNewWorkWhileOpen() {
    var r = MyActivityRefresh()
    func fetch(showing: Bool, revision: Int) -> Bool { r.shouldFetch(showing: showing, revision: revision) }
    #expect(fetch(showing: true, revision: 5), "opening the tab")
    #expect(!fetch(showing: true, revision: 5), "nothing changed")
    #expect(fetch(showing: true, revision: 6), "the workspace changed while the tab is open")
    #expect(!fetch(showing: false, revision: 7), "not while another page is shown")
    #expect(fetch(showing: true, revision: 7), "back or forward to the tab")
    #expect(!fetch(showing: false, revision: 7))
    #expect(fetch(showing: true, revision: 7), "coming back fetches even when nothing changed here")
}

// MARK: 5. No `:shortcode:` completion inside code (EDIT-18)

@Test func shortcodesStayLiteralInsideCode() {
    #expect(EmojiShortcodes.query("Run `a :ta", caret: 10) == nil, "inside an inline code span still being typed")
    #expect(EmojiShortcodes.query("x `:ta` y", caret: 6) == nil, "inside a closed code span")
    #expect(EmojiShortcodes.completed("`echo :tada:", caret: 12) == nil)
    let fenced = "```\nlet x = :ta"
    #expect(EmojiShortcodes.query(fenced, caret: (fenced as NSString).length) == nil, "inside a fenced block")
    let after = "```\ncode\n```\nShip :ta"
    #expect(EmojiShortcodes.query(after, caret: (after as NSString).length)?.query == "ta", "after the block closes")
    #expect(EmojiShortcodes.query("`code` then :ta", caret: 15)?.query == "ta", "after a closed span")
    #expect(EmojiShortcodes.completed("`x` :tada:", caret: 10)?.emoji == "🎉")
}

// MARK: 6. Custom `:name:` renders as the image (ISS-32)

@Test func customEmojiSpansAreFoundOnlyForKnownNamesOutsideCode() {
    let urls = ["shipit": "/api/files/f1", "party_parrot": "/api/files/f2"]
    let text = "Done :shipit: and :party_parrot: but not :nope: or `:shipit:` at 10:30:45"
    let spans = CustomEmojiSpans.find(in: text) { urls[$0] }
    let ns = text as NSString
    #expect(spans.map { ns.substring(with: $0.range) } == [":shipit:", ":party_parrot:"])
    #expect(spans.map(\.url) == ["/api/files/f1", "/api/files/f2"])
    let fenced = "```\n:shipit:\n```\n:shipit:"
    #expect(CustomEmojiSpans.find(in: fenced) { urls[$0] }.map(\.range.location) == [17])
    #expect(CustomEmojiSpans.find(in: "no emoji here") { urls[$0] }.isEmpty)
}

// MARK: 7. Default home choices (NAV-14)

@MainActor
@Test func defaultHomeOffersPagesPublicTeamsAndViewsAndProjectsOpenToEveryone() throws {
    let ws = try fixture()
    let ids = WorkspaceHome.choices(in: ws).map(\.id)
    #expect(Array(ids.prefix(4)) == ["inbox", "mine", "projects", "views"])
    #expect(ids.contains("team:t1") && ids.contains("team:t2"))
    #expect(!ids.contains("team:t3"), "a private team")
    #expect(!ids.contains("team:t4"), "a deleted team")
    #expect(ids.contains("project:p1"))
    #expect(!ids.contains("project:p2"), "a project in a private team")
    #expect(!ids.contains("project:p3"), "a deleted project")
    #expect(ids.contains("view:everyone") && ids.contains("view:tab-a") && ids.contains("view:ptab"))
    #expect(!ids.contains("view:mine"), "a personal view")
    #expect(!ids.contains("view:ops"), "a private team's view")
    #expect(!ids.contains("view:secret-tab"), "a tab of a project not open to everyone")
    #expect(WorkspaceHome.choices(in: ws).first { $0.id == "project:p1" }?.title == "Project: Sync engine")
}

// MARK: 8. "No owner" in the new-initiative sheet (INIT-01)

@MainActor
@Test func creatingAnInitiativeWithNoOwnerSendsNoOwner() throws {
    let ws = try fixture()
    let noOwner: String? = nil   // what the sheet holds after "No owner"
    let id = try #require(ws.createInitiative(name: "Unowned", ownerId: noOwner))
    #expect(ws.initiatives[id]?.ownerId == nil)
    #expect(ws.store.outbox().last?.data["owner_id"] == .null)
    let mine = try #require(ws.createInitiative(name: "Default"))
    #expect(ws.initiatives[mine]?.ownerId == "u1", "left out, the creator owns it")
    let theirs = try #require(ws.createInitiative(name: "Theirs", ownerId: "u2"))
    #expect(ws.initiatives[theirs]?.ownerId == "u2")
}

// MARK: 9. Moving saved views (VIEW-09)

@MainActor
@Test func aPinnedViewMovedToAnotherTeamGoesLastOnItsTabs() throws {
    let ws = try fixture()
    ws.moveView("tab-a", toTeam: "t2")
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.data["team_id"] == .string("t2"))
    #expect(sent.data["sort_order"] == .number(5), "after Mobile two (4)")
    #expect(ws.teamTabs("t2").map(\.id) == ["m1", "m2", "tab-a"])
}

@MainActor
@Test func aViewMovesIntoAProjectOrAnInitiative() throws {
    let ws = try fixture()
    ws.moveView("everyone", toProject: "p1")
    let sent = try #require(ws.store.outbox().last)
    #expect(sent.data["project_id"] == .string("p1") && sent.data["team_id"] == .null && sent.data["sort_order"] == .number(3))
    #expect(ws.views["everyone"]?.scope == .project("p1"))
    #expect(ws.projectTabs("p1").map(\.id) == ["ptab", "everyone"])
    ws.moveView("everyone", toProject: "p3")
    #expect(ws.views["everyone"]?.projectId == "p1", "never into a deleted project")
    // A pinned team tab leaves the team's tabs when it becomes a project tab.
    ws.moveView("tab-a", toProject: "p1")
    #expect(ws.store.outbox().last?.data["pinned"] == .bool(false))
    // Initiatives: the view leaves its team or project.
    ws.moveView("ptab", toInitiative: "i1")
    let moved = try #require(ws.store.outbox().last)
    #expect(moved.data["initiative_id"] == .string("i1") && moved.data["project_id"] == .null && moved.data["team_id"] == .null)
    #expect(ws.views["ptab"]?.scope == .initiative("i1") && ws.scopeName(ws.views["ptab"]!) == "Ship native apps")
    // Back to the workspace clears the initiative too.
    ws.moveView("ptab", toTeam: nil)
    #expect(ws.store.outbox().last?.data["initiative_id"] == .null)
    #expect(ws.views["ptab"]?.scope == .workspace)
    // A server that does not send initiative_id yet: the view decodes with none.
    #expect(SavedView(row: ["id": "x", "name": "X"])?.initiativeId == nil)
}
