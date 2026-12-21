import Foundation
import Testing
@testable import TangentKit

// Product decisions, each pinned by a test.

@MainActor
private func decisionsFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "color": "#E5484D"]],
        "teams": [["id": "eng", "key": "ENG", "name": "Engineering", "issue_seq": 2]],
        "workflow_states": [
            ["id": "todo", "team_id": "eng", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "done", "team_id": "eng", "name": "Done", "type": "completed", "position": 2],
        ],
    ], seq: 1)
    ws.meId = "u1"
    return ws
}

// MARK: 1. Auto-archive is always on

@MainActor
@Test func autoArchiveIsAlwaysOnAndAutoCloseStaysOptional() throws {
    let ws = try decisionsFixture()
    #expect(Workspace.autoArchiveMonths == [1, 3, 6, 9, 12], "no Never: autoArchivePeriod is required")
    #expect(Workspace.autoCloseMonths == [0, 1, 3, 6, 9, 12], "auto-close can stay off")
    #expect(ws.teams["eng"]?.autoArchiveMonths == 6, "a team row without the field reads as the six-month default")
    ws.setAutoArchive(team: "eng", months: 0)
    #expect(ws.teams["eng"]?.autoArchiveMonths == 6, "off is refused locally too")
    ws.setAutoArchive(team: "eng", months: 9)
    #expect(ws.teams["eng"]?.autoArchiveMonths == 9)
}

// MARK: 2. Projects get a real archived state

@MainActor
@Test func archivedProjectsLeaveListsAndPickersButStayReachable() throws {
    let ws = try decisionsFixture()
    ws.apply(ops: [
        Op(seq: 2, entity: "projects", id: "live", kind: "upsert", data: ["id": "live", "name": "Live engine", "team_ids": ["eng"], "status": "started"]),
        Op(seq: 3, entity: "projects", id: "old", kind: "upsert",
           data: ["id": "old", "name": "Old engine", "team_ids": ["eng"], "status": "completed", "completed_at": "2026-01-02T00:00:00.000Z",
                  "archived_at": "2026-07-02T00:00:00.000Z", "auto_archived_at": "2026-07-02T00:00:00.000Z"]),
        Op(seq: 4, entity: "projects", id: "binned", kind: "upsert",
           data: ["id": "binned", "name": "Binned engine", "team_ids": ["eng"], "status": "completed", "deleted_at": "2026-12-01T00:00:00.000Z"]),
    ])
    let old = try #require(ws.projects["old"], "reachable by link")
    #expect(old.archivedAt != nil && old.autoArchivedAt != nil && !old.isLive)
    #expect(ws.sortedProjects.map(\.id) == ["live"], "lists and views leave archived and deleted projects out")
    #expect(ws.projects(team: "eng").map(\.id) == ["live"])
    #expect(ws.searchProjects("engine").map(\.id).contains("old"), "search still finds archived projects")
    #expect(ws.archivedProjects(team: "eng").map(\.id) == ["old"], "the Archive page lists archived projects only")
    #expect(ws.deletedProjects(team: "eng").map(\.id) == ["binned"])

    ws.unarchiveProject("old")
    #expect(ws.projects["old"]?.archivedAt == nil, "restore clears the archive locally at once")
    #expect(ws.sortedProjects.map(\.id).contains("old"))
    ws.unarchiveProject("live")  // nothing to restore: no write

    // The lead's inbox line.
    let n = try #require(InboxNotification(row: ["id": "n1", "user_id": "u1", "actor_id": "system-tangent", "kind": "project_auto_archived",
                                                 "project_id": "old", "data": ["months": 6], "created_at": "2026-07-02T00:00:00.000Z"]))
    #expect(n.kind == .projectAutoArchived && n.kind.isProjectKind)
    #expect(ws.projectSentence(n) == "archived Old engine: it was closed for 6 months")
}

// MARK: 3. Mentions show live titles

@MainActor
@Test func mentionChipsShowTheCurrentIdentifierStatusAndTitle() throws {
    let ws = try decisionsFixture()
    ws.apply(ops: [
        Op(seq: 2, entity: "issues", id: "i1", kind: "upsert",
           data: ["id": "i1", "team_id": "eng", "number": 1, "title": "Renamed sync engine", "state_id": "done", "priority": 0, "sort_order": 1, "label_ids": []]),
        Op(seq: 3, entity: "issues", id: "i2", kind: "upsert",
           data: ["id": "i2", "team_id": "eng", "number": 2, "title": "Gone", "state_id": "todo", "priority": 0, "sort_order": 2, "label_ids": [],
                  "trashed_at": "2026-12-01T00:00:00.000Z"]),
        Op(seq: 4, entity: "issues", id: "i3", kind: "upsert",
           data: ["id": "i3", "team_id": "eng", "number": 3, "title": "Moved here", "state_id": "todo", "priority": 0, "sort_order": 3, "label_ids": [],
                  "previous_identifiers": ["APP-7"]]),
        Op(seq: 5, entity: "projects", id: "p1", kind: "upsert", data: ["id": "p1", "name": "Sync engine v2", "team_ids": ["eng"], "status": "started"]),
        Op(seq: 6, entity: "projects", id: "p2", kind: "upsert", data: ["id": "p2", "name": "Binned", "team_ids": ["eng"], "status": "started", "deleted_at": "2026-12-01T00:00:00.000Z"]),
        Op(seq: 7, entity: "documents", id: "d1", kind: "upsert", data: ["id": "d1", "title": "Release checklist", "body": "", "team_id": "eng", "sort_order": 1]),
    ])
    // The text written when the mention was inserted is not what the chip shows.
    let issue = ws.mentionDisplay(kind: .issue, url: "tangent://issue/ENG-1", stored: "ENG-1 Sync engine")
    #expect(issue == Workspace.MentionDisplay(text: "ENG-1 Renamed sync engine", icon: .status(.completed), isLive: true))
    #expect(ws.mentionDisplay(kind: .issue, url: "tangent://issue/i1", stored: "x").text == "ENG-1 Renamed sync engine", "by id too")
    #expect(ws.mentionDisplay(kind: .issue, url: "tangent://issue/APP-7", stored: "APP-7 Moved").text == "ENG-3 Moved here", "an old identifier shows the current one")
    #expect(ws.mentionDisplay(kind: .issue, url: "https://tangent.example/eng/issue/ENG-1/sync-engine", stored: "ENG-1 Sync").text == "ENG-1 Renamed sync engine", "an issue address")
    // Unknown or trashed: the stored text.
    #expect(ws.mentionDisplay(kind: .issue, url: "tangent://issue/ENG-2", stored: "ENG-2 Gone for good") == Workspace.MentionDisplay(text: "ENG-2 Gone for good", icon: nil, isLive: false))
    #expect(ws.mentionDisplay(kind: .issue, url: "tangent://issue/ZZZ-9", stored: "ZZZ-9 Elsewhere").isLive == false)
    // Projects and pages show their current name.
    #expect(ws.mentionDisplay(kind: .project, url: "tangent://project/p1", stored: "Sync engine v1") == Workspace.MentionDisplay(text: "Sync engine v2", icon: .project, isLive: true))
    #expect(ws.mentionDisplay(kind: .project, url: "tangent://project/p2", stored: "Old name").text == "Old name", "a deleted project keeps the stored text")
    #expect(ws.mentionDisplay(kind: .page, url: "tangent://document/d1", stored: "Checklist") == Workspace.MentionDisplay(text: "Release checklist", icon: .page, isLive: true))
    #expect(ws.mentionDisplay(kind: .page, url: "tangent://document/nope", stored: "Checklist").text == "Checklist")
    #expect(ws.mentionDisplay(kind: .date, url: "tangent://date/2026-12-08", stored: "Dec 8, 2026").isLive == false, "dates are not looked up")
}

@Test func mentionChipsKeepTheMarkdownAndFindIssueAddresses() {
    let md = "See [ENG-1 Sync engine](tangent://issue/ENG-1), [ENG-1 old](https://tangent.example/eng/issue/ENG-1/sync) and [#4](https://github.com/o/r/issues/4)."
    let chips = MarkdownBlocks.mentionChips(in: md)
    #expect(chips.map(\.kind) == [.issue, .issue], "the GitHub issue link is not an issue mention")
    #expect(chips.map(\.url) == ["tangent://issue/ENG-1", "https://tangent.example/eng/issue/ENG-1/sync"])
    let ns = md as NSString
    #expect(ns.substring(with: chips[0].label) == "ENG-1 Sync engine", "the stored label is still in the text, unchanged")
    #expect(chips[1].hidden.map { ns.substring(with: $0) } == ["[", "](https://tangent.example/eng/issue/ENG-1/sync)"])
    #expect(MarkdownBlocks.mentionChips(in: "```\n[ENG-1 x](tangent://issue/ENG-1)\n```").isEmpty, "not in code")
}

// MARK: 4. Mermaid source hidden until clicked

@Test func mermaidSourceShowsOnlyWhileTheCaretIsInIt() {
    let md = "Intro\n```mermaid\nflowchart LR\nA --> B\n```\nAfter\n```swift\nlet x = 1\n```\n```mermaid\nsequenceDiagram\n"
    let ns = md as NSString
    let at = { (s: String) in ns.range(of: s).location }
    let blocks = MarkdownBlocks.mermaidBlocks(in: md)
    #expect(blocks.count == 2, "the swift block is not a diagram")
    let first = blocks[0]
    func shown(_ caret: Int, length: Int = 0, focused: Bool = true) -> [Bool] {
        MarkdownBlocks.mermaidSourceShown(in: md, selection: NSRange(location: caret, length: length), focused: focused)
    }
    // Rendered as the diagram only while the caret is elsewhere or the editor is not focused.
    #expect(shown(at("Intro"))[0] == false)
    #expect(shown(at("After"))[0] == false, "the line after the block is outside it")
    #expect(shown(at("A --> B"), focused: false)[0] == false, "an unfocused or read-only editor shows the diagram")
    // The caret inside it (a click, or the arrow keys) reveals the source; leaving hides it again.
    #expect(shown(at("A --> B"))[0] == true)
    #expect(shown(first.open.location)[0] == true, "on the opening fence")
    #expect(shown(NSMaxRange(first.close!))[0] == true, "at the end of the closing fence")
    #expect(shown(at("Intro"), length: at("After") - at("Intro"))[0] == true, "a selection across it")
    // A click on the diagram puts the caret at the start of the source.
    #expect(MarkdownBlocks.mermaidClickCaret(first) == at("flowchart LR"))
    // A block still being typed (no closing fence) has no diagram yet: its source always shows.
    #expect(shown(at("Intro"))[1] == true)
}
