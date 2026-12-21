import Foundation
import Testing
@testable import TangentKit

// KEY-03, KEY-05, KEY-10, KEY-11, KEY-14, NAV-02, NAV-03, VIEW-19.

@Test func chordParserRunsGoOpenAndMarkSequences() {
    var p = ChordParser()
    let t = Date(timeIntervalSince1970: 1000)
    #expect(p.feed("g", at: t) == .pending("g"))
    #expect(p.feed("i", at: t.addingTimeInterval(0.4)) == .action(.goInbox))
    #expect(!p.isPending)
    #expect(p.feed("g", at: t) == .pending("g"))
    #expect(p.feed("T", at: t.addingTimeInterval(0.2)) == .action(.goTriage), "case does not matter")
    #expect(p.feed("o", at: t) == .pending("o"))
    #expect(p.feed("u", at: t.addingTimeInterval(1)) == .action(.openUser))
    #expect(p.feed("m", at: t) == .pending("m"))
    #expect(p.feed("b", at: t.addingTimeInterval(1)) == .action(.markBlockedBy))
}

@Test func chordParserTimesOutCancelsAndPassesOtherKeys() {
    var p = ChordParser()
    let t = Date(timeIntervalSince1970: 1000)
    #expect(p.feed("j", at: t) == .none, "j is not a prefix")
    #expect(p.feed("g", at: t) == .pending("g"))
    // (G Q is Go to customers now, so "z" is the unknown second key.)
    #expect(p.feed("z", at: t.addingTimeInterval(0.5)) == .cancelled, "an unknown second key ends the sequence")
    #expect(p.feed("z", at: t.addingTimeInterval(0.6)) == .none)
    #expect(p.feed("g", at: t) == .pending("g"))
    #expect(p.feed("q", at: t.addingTimeInterval(0.5)) == .action(.goCustomers))
    // Too slow: the prefix has expired, so the second key is an ordinary key again.
    #expect(p.feed("g", at: t) == .pending("g"))
    #expect(p.feed("i", at: t.addingTimeInterval(ChordParser.timeout + 0.1)) == .none)
    // A slow "g" then "g" restarts the sequence.
    #expect(p.feed("g", at: t) == .pending("g"))
    #expect(p.feed("g", at: t.addingTimeInterval(5)) == .pending("g"))
    // Prefixes that may not start now pass through.
    p.reset()
    #expect(p.feed("m", at: t, allowedPrefixes: ["g", "o"]) == .none)
}

@Test func registryCoversEveryChordAndFeatureHotkey() {
    // Every chord action has exactly one registered sequence, and no sequence is used twice.
    for action in ChordAction.allCases {
        #expect(Shortcuts.all.filter { $0.action == action }.count == 1, "\(action) registered once")
    }
    let chords = Shortcuts.all.compactMap { $0.chord?.joined(separator: " ") }
    #expect(Set(chords).count == chords.count, "no duplicate sequences")
    // W starts W then O, Work on issue's coding tools (ISS-39, wave 31).
    #expect(Shortcuts.chordPrefixes == ["g", "o", "m", "w"])
    let ids = Shortcuts.all.map(\.id)
    #expect(Set(ids).count == ids.count, "ids are unique")
    // Per-feature hotkeys (KEY-14) are in the registry the help panel reads.
    for id in ["layout", "filter", "display", "estimate", "due-date", "markBlockedBy", "markBlocking", "markRelated", "markDuplicate",
               "sub-issue", "parent", "create-template", "subscribe", "triage-snooze", "inbox-snooze", "favorite", "help", "shortcuts",
               "workOnIssue", "last-coding-tool"] {
        #expect(Shortcuts.shortcut(id) != nil, "\(id) is registered")
    }
    // No two shortcuts in a section share the same keys.
    for (section, list) in Shortcuts.sections() {
        let labels = list.map(\.label)
        #expect(Set(labels).count == labels.count, "\(section.rawValue) has no clashing keys")
    }
    #expect(Shortcuts.label("due-date") == "⇧D")
    #expect(Shortcuts.chord(.goInbox)?.label == "G I")
    #expect(Shortcuts.sections(matching: "cycle").flatMap(\.1).map(\.id).contains("goCurrentCycle"))
    #expect(Shortcuts.sections(matching: "G I").flatMap(\.1).map(\.id) == ["goInbox"], "searching by keys")
}

@Test func paletteScopePrefixesNarrowTheMenu() {
    #expect(PaletteScope.parse("p sync")! == (.projects, "sync"))
    #expect(PaletteScope.parse("u ")! == (.users, ""))
    #expect(PaletteScope.parse("I  websocket ")! == (.issues, "websocket"))
    for (letter, scope) in [("t", PaletteScope.teams), ("l", .labels), ("f", .favorites), ("d", .documents)] {
        #expect(PaletteScope.parse("\(letter) x")?.0 == scope)
    }
    #expect(PaletteScope.parse("pa") == nil)
    #expect(PaletteScope.parse("p") == nil)
    #expect(PaletteScope.parse("x foo") == nil, "unknown letter")
    #expect(PaletteScope.parse("go to") == nil, "words are ordinary searches")
    #expect(PaletteScope.of(.openLabel) == .labels)
    #expect(PaletteScope.of(.goInbox) == nil)
}

@Test func favoritePagesRoundTrip() {
    #expect(FavoritePage(targetId: "inbox") == .workspace("inbox"))
    #expect(FavoritePage(targetId: "team:t1:active") == .team("t1", .active))
    #expect(FavoritePage(targetId: "team:t1:cycle-current") == .team("t1", .currentCycle))
    #expect(FavoritePage(targetId: "team:t1:sideways") == nil)
    #expect(FavoritePage.team("t9", .upcomingCycle).targetId == "team:t9:cycle-upcoming")
}

@MainActor
private func favoritesFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let iso = ISO8601DateFormatter()
    ws.replaceAll(entities: [
        "cycles": [
            ["id": "cy1", "team_id": "t1", "number": 1,
             "starts_at": .string(iso.string(from: Date().addingTimeInterval(-86_400))), "ends_at": .string(iso.string(from: Date().addingTimeInterval(6 * 86_400)))],
            ["id": "cy2", "team_id": "t1", "number": 2,
             "starts_at": .string(iso.string(from: Date().addingTimeInterval(6 * 86_400))), "ends_at": .string(iso.string(from: Date().addingTimeInterval(13 * 86_400)))],
        ],
        "users": [["id": "u1", "name": "Maya", "role": "admin", "active": true], ["id": "u2", "name": "Jonas", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent", "issue_seq": 3]],
        "workflow_states": [
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "One", "state_id": "s-done", "assignee_id": "u2", "priority": 1, "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Two", "state_id": "s-todo", "assignee_id": "u2", "priority": 3, "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Three", "state_id": "s-todo", "assignee_id": "u2", "priority": 1, "label_ids": []],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Mine", "state_id": "s-todo", "assignee_id": "u1", "label_ids": []],
            ["id": "i5", "team_id": "t1", "number": 5, "title": "Old", "state_id": "s-done", "assignee_id": "u2", "archived_at": "2026-11-01T00:00:00.000Z", "label_ids": []],
        ],
        "favorites": [
            ["id": "f-inbox", "user_id": "u1", "kind": "page", "target_id": "inbox", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "folder", "user_id": "u1", "kind": "folder", "target_id": "folder", "name": "Sprint", "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "f-i1", "user_id": "u1", "kind": "issue", "target_id": "i1", "folder_id": "folder", "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "f-active", "user_id": "u1", "kind": "page", "target_id": "team:t1:active", "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "f-gone", "user_id": "u1", "kind": "page", "target_id": "team:nope:backlog", "sort_order": 4, "created_at": "2026-12-01T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

@MainActor @Test func favoriteFoldersNestAndFileInAndOut() throws {
    let ws = try favoritesFixture()
    #expect(ws.favoriteTree.map(\.id) == ["f-inbox", "folder", "f-active"], "a deleted team's page favorite is hidden")
    #expect(ws.favoriteTree[1].children.map(\.id) == ["f-i1"])
    #expect(ws.favoriteTargets.map(\.id) == ["f-inbox", "f-i1", "f-active"], "the picker lists what leads somewhere, folders opened")

    // Drag the inbox favorite into the folder, before the issue.
    ws.fileFavorite("f-inbox", in: "folder", at: 0)
    let m = try #require(ws.store.outbox().last)
    #expect(m.data["folder_id"]?.string == "folder")
    #expect(ws.favoriteTree.map(\.id) == ["folder", "f-active"])
    #expect(ws.favoriteTree[0].children.map(\.id) == ["f-inbox", "f-i1"])
    // And out again, to the end of the top level.
    ws.fileFavorite("f-inbox", in: nil)
    #expect(ws.store.outbox().last?.data["folder_id"] == .null)
    #expect(ws.favoriteTree.map(\.id) == ["folder", "f-active", "f-inbox"])
    // Folders do not go into folders; non-folders are not folders.
    ws.fileFavorite("folder", in: "folder")
    ws.fileFavorite("f-active", in: "f-inbox")
    #expect(ws.favoriteTree.map(\.id) == ["folder", "f-active", "f-inbox"])

    // Create, rename and delete a folder; its contents return to the top level.
    let id = try #require(ws.createFavoriteFolder(name: " Later "))
    #expect(ws.favorites[id]?.name == "Later" && ws.favorites[id]?.targetId == id)
    #expect(ws.createFavoriteFolder(name: "  ") == nil)
    ws.renameFavoriteFolder(id, to: "Next sprint")
    #expect(ws.favorites[id]?.name == "Next sprint")
    ws.deleteFavoriteFolder("folder")
    #expect(ws.favorites["f-i1"]?.folderId == nil)
    #expect(ws.favoriteTree.contains { $0.id == "f-i1" })
}

@MainActor @Test func rollingCycleFavoritesAndProfileIssues() throws {
    let ws = try favoritesFixture()
    #expect(ws.cycle(for: .currentCycle, team: "t1")?.id == "cy1")
    #expect(ws.cycle(for: .upcomingCycle, team: "t1")?.id == "cy2")
    #expect(ws.cycle(for: .active, team: "t1") == nil)
    // VIEW-19: a person's assigned issues, open ones first, then by priority.
    #expect(ws.assignedIssues("u2").map(\.id) == ["i3", "i2", "i1"])
    #expect(ws.assignedIssues("u1").map(\.id) == ["i4"])
    // KEY-10's archive page: the archived scope lists only archived issues; others never do.
    let archived = ws.issues.values.filter { IssueFilter(teamId: "t1", scope: .archived).matches($0, in: ws) }.map(\.id)
    #expect(archived == ["i5"])
    #expect(!IssueFilter(teamId: "t1", scope: .all).matches(ws.issues["i5"]!, in: ws))
}

@Test func workspaceHomeDecodes() throws {
    let json = #"{"default_home":"team:t1","welcome_message":"Hi","editable":false,"welcome":{"message":"Hi","home":"team:t1"}}"#
    let h = try JSONDecoder().decode(WorkspaceHome.self, from: Data(json.utf8))
    #expect(h.defaultHome == "team:t1" && h.welcome?.message == "Hi" && !h.editable)
    let none = try JSONDecoder().decode(WorkspaceHome.self, from: Data(#"{"default_home":null,"welcome_message":null,"editable":true,"welcome":null}"#.utf8))
    #expect(none.welcome == nil && none.editable)
}

/// NAV-01: pages, initiatives, dashboards, releases and pull requests are favorites too; one
/// whose target this device does not have stays out of the sidebar. KEY-03: the `d ` scope
/// lists pages, most recently edited first, or the ones matching what is typed.
@MainActor @Test func documentAndOtherNewFavoriteKindsAndTheDocumentsScope() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    let at = "2026-12-01T00:00:00.000Z"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya", "role": "admin", "active": true]],
        "documents": [
            ["id": "d1", "title": "Release checklist", "body": "Ship it", "workspace": true, "updated_at": "2026-12-02T00:00:00.000Z"],
            ["id": "d2", "title": "Onboarding guide", "body": "Read the release notes first", "workspace": true, "updated_at": "2026-12-05T00:00:00.000Z"],
        ],
        "initiatives": [["id": "in1", "name": "Grow", "number": 1, "identifier": "I-1", "status": "planned"]],
        "dashboards": [["id": "db1", "name": "Delivery", "filters": [:], "created_at": .string(at)]],
        "releases": [["id": "r1", "pipeline_id": "p1", "name": "1.0", "created_at": .string(at)]],
        "pull_requests": [["id": "pr1", "user_id": "u1", "repo": "acme/web", "number": 7, "title": "Fix login", "state": "open"]],
        "favorites": [
            ["id": "f-d1", "user_id": "u1", "kind": "document", "target_id": "d1", "sort_order": 1, "created_at": .string(at)],
            ["id": "f-in1", "user_id": "u1", "kind": "initiative", "target_id": "in1", "sort_order": 2, "created_at": .string(at)],
            ["id": "f-db1", "user_id": "u1", "kind": "dashboard", "target_id": "db1", "sort_order": 3, "created_at": .string(at)],
            ["id": "f-r1", "user_id": "u1", "kind": "release", "target_id": "r1", "sort_order": 4, "created_at": .string(at)],
            ["id": "f-pr1", "user_id": "u1", "kind": "pull_request", "target_id": "pr1", "sort_order": 5, "created_at": .string(at)],
            ["id": "f-gone", "user_id": "u1", "kind": "document", "target_id": "d-gone", "sort_order": 6, "created_at": .string(at)],
        ],
    ], seq: 10)
    #expect(FavoriteKind(rawValue: "pull_request") == .pullRequest)
    #expect(ws.favoriteTargets.map(\.id) == ["f-d1", "f-in1", "f-db1", "f-r1", "f-pr1"], "a favorite of a page this device lacks is hidden")
    #expect(ws.favorite(.document, "d1")?.id == "f-d1")
    // Starring a page sends a document favorite.
    ws.toggleFavorite(.document, "d2")
    #expect(ws.store.outbox().last?.data["kind"]?.string == "document")
    #expect(ws.favorite(.document, "d2") != nil)

    #expect(ws.paletteDocuments("").map(\.id) == ["d2", "d1"], "most recently edited first")
    #expect(ws.paletteDocuments("check").map(\.id) == ["d1"])
    #expect(ws.paletteDocuments("release").first?.id == "d1", "a title match ranks above a body match")
    #expect(PaletteScope.parse("d onb")! == (.documents, "onb"))
}
